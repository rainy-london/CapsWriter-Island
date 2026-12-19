//! Native Rust Qwen3-ASR-1.7B inference engine:
//! 128-bin Slaney Whisper Mel -> Split ONNX Encoder (Frontend + Backend, DirectML/CPU)
//! -> GGUF token embedding splice -> llama.cpp Vulkan/CPU decoder with repetition abort & retry.

use crate::asr::gguf_embd::GgufEmbeddingTable;
use crate::asr::llama_ffi::{LlamaContext, LlamaModel, LlamaPos, LlamaSampler, LlamaToken};
use crate::asr::mel::{qwen3_feat_output_len, WhisperMel};
use crate::asr::{build_ort_session, find_file_in_dir, session_first_input_is_f16, AsrEngine, AsrResult};
use half::f16;
use ort::session::Session;
use ort::value::Tensor;
use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const DML_PAD_SEC: usize = 30;
const CHUNK_SEC: usize = 80;
const OVERLAP_SEC: usize = 4;

pub struct Qwen3AsrEngine {
    model_id: String,
    mel: WhisperMel,
    sess_fe: Session,
    sess_be: Session,
    fe_is_f16: bool,
    be_is_f16: bool,
    active_dml: bool,
    h_target_len: usize,

    // Drop order matters: ctx must drop BEFORE model!
    ctx: LlamaContext,
    model: LlamaModel,
    embd_table: GgufEmbeddingTable,

    id_im_start: LlamaToken,
    id_im_end: LlamaToken,
    id_audio_start: LlamaToken,
    id_audio_end: LlamaToken,
    id_asr_text: LlamaToken,
}

impl Qwen3AsrEngine {
    pub fn load(
        model_id: &str,
        model_dir: &Path,
        runtime_dir: &Path,
        use_gpu: bool,
    ) -> Result<Self, String> {
        let fe_path = find_file_in_dir(model_dir, "qwen3_asr_encoder_frontend.onnx")
            .ok_or_else(|| "缺少 qwen3_asr_encoder_frontend.onnx".to_string())?;
        let be_path = find_file_in_dir(model_dir, "qwen3_asr_encoder_backend.onnx")
            .ok_or_else(|| "缺少 qwen3_asr_encoder_backend.onnx".to_string())?;
        let gguf_path = find_file_in_dir(model_dir, "qwen3_asr_llm.gguf")
            .ok_or_else(|| "缺少 qwen3_asr_llm.gguf".to_string())?;

        let (sess_fe, dml_fe) = build_ort_session(runtime_dir, &fe_path, use_gpu)?;
        let (sess_be, dml_be) = build_ort_session(runtime_dir, &be_path, use_gpu)?;
        let fe_is_f16 = session_first_input_is_f16(&sess_fe);
        let be_is_f16 = session_first_input_is_f16(&sess_be);
        let active_dml = dml_fe && dml_be;

        let embd_table = GgufEmbeddingTable::open(&gguf_path)?;
        let model = LlamaModel::load(runtime_dir, &gguf_path, use_gpu)?;
        let ctx = LlamaContext::new(&model, 2048, 4096)?;

        let id_im_start = model.token_to_id("<|im_start|>");
        let id_im_end = model.token_to_id("<|im_end|>");
        let id_audio_start = model.token_to_id("<|audio_start|>");
        let id_audio_end = model.token_to_id("<|audio_end|>");
        let id_asr_text = model.token_to_id("<asr_text>");

        let mut engine = Self {
            model_id: model_id.to_string(),
            mel: WhisperMel::new(),
            sess_fe,
            sess_be,
            fe_is_f16,
            be_is_f16,
            active_dml,
            h_target_len: DML_PAD_SEC * 13,
            ctx,
            model,
            embd_table,
            id_im_start,
            id_im_end,
            id_audio_start,
            id_audio_end,
            id_asr_text,
        };

        // Warmup encoder + Vulkan LLM once so the very first user utterance is instant (~0.12s)
        let warmup_samples = if engine.active_dml {
            16_000 * DML_PAD_SEC
        } else {
            16_000 * 2
        };
        let dummy = vec![0.0f32; warmup_samples];
        let _ = engine.encode_audio(&dummy);
        if use_gpu {
            let short_dummy = vec![0.0f32; 16_000];
            let _ = engine.decode_chunk(&short_dummy, "auto", "");
        }

        Ok(engine)
    }

    fn encode_audio(&mut self, audio_16k: &[f32]) -> Result<(Vec<f32>, usize, usize), String> {
        let (mel_data, n_mels, t_frames) = self.mel.extract(audio_16k);
        if t_frames == 0 {
            return Err("音频过短，无法提取梅尔特征".into());
        }

        // 1. Pad time axis to multiple of 100 and run frontend per 100-frame chunk
        let pad_len = (100 - (t_frames % 100)) % 100;
        let t_padded = t_frames + pad_len;
        let num_chunks = t_padded / 100;

        let mut hidden_all: Vec<f32> = Vec::new();
        let mut hidden_dim = 0usize;
        let mut total_fe_frames = 0usize;

        for c in 0..num_chunks {
            let t0 = c * 100;
            let mut chunk_f32 = vec![0.0f32; n_mels * 100];
            for m in 0..n_mels {
                let dst_off = m * 100;
                let src_off = m * t_frames;
                let valid = t_frames.saturating_sub(t0).min(100);
                if valid > 0 {
                    chunk_f32[dst_off..dst_off + valid]
                        .copy_from_slice(&mel_data[src_off + t0..src_off + t0 + valid]);
                }
            }

            let outputs = if self.fe_is_f16 {
                let chunk_f16: Vec<f16> = chunk_f32.iter().map(|&v| f16::from_f32(v)).collect();
                let tensor = Tensor::from_array(([1usize, n_mels, 100usize], chunk_f16))
                    .map_err(|e| format!("构造 frontend f16 tensor 失败: {e}"))?;
                self.sess_fe
                    .run(ort::inputs!["chunk_mel" => tensor])
                    .map_err(|e| format!("Qwen3 Frontend 推理失败: {e}"))?
            } else {
                let tensor = Tensor::from_array(([1usize, n_mels, 100usize], chunk_f32))
                    .map_err(|e| format!("构造 frontend f32 tensor 失败: {e}"))?;
                self.sess_fe
                    .run(ort::inputs!["chunk_mel" => tensor])
                    .map_err(|e| format!("Qwen3 Frontend 推理失败: {e}"))?
            };

            let (shape, vals) = extract_f32_or_f16(&outputs[0])?;
            if shape.len() < 3 {
                return Err(format!("Frontend 输出维度异常: {:?}", shape));
            }
            let chunk_frames = shape[1] as usize;
            hidden_dim = shape[2] as usize;
            hidden_all.extend_from_slice(&vals);
            total_fe_frames += chunk_frames;
        }

        // Slice to exact valid output length
        let t_out = qwen3_feat_output_len(t_frames).min(total_fe_frames);
        if t_out == 0 || hidden_dim == 0 {
            return Err("Frontend 未输出有效特征帧".into());
        }
        hidden_all.truncate(t_out * hidden_dim);

        // 2. Backend Transformer (with fixed-shape padding on DirectML)
        let (be_seq_len, be_hidden, mask_f32) = if self.active_dml && t_out < self.h_target_len {
            let target = self.h_target_len;
            let mut padded_h = vec![0.0f32; target * hidden_dim];
            padded_h[..t_out * hidden_dim].copy_from_slice(&hidden_all);
            let mut mask = vec![0.0f32; target * target];
            for row in 0..target {
                let row_off = row * target;
                for col in t_out..target {
                    mask[row_off + col] = -10000.0;
                }
            }
            (target, padded_h, mask)
        } else {
            let mask = vec![0.0f32; t_out * t_out];
            (t_out, hidden_all, mask)
        };

        let be_outputs = if self.be_is_f16 {
            let h_f16: Vec<f16> = be_hidden.iter().map(|&v| f16::from_f32(v)).collect();
            let m_f16: Vec<f16> = mask_f32.iter().map(|&v| f16::from_f32(v)).collect();
            let t_h = Tensor::from_array(([1usize, be_seq_len, hidden_dim], h_f16))
                .map_err(|e| format!("构造 backend hidden f16 失败: {e}"))?;
            let t_m = Tensor::from_array(([1usize, 1usize, be_seq_len, be_seq_len], m_f16))
                .map_err(|e| format!("构造 backend mask f16 失败: {e}"))?;
            self.sess_be
                .run(ort::inputs!["hidden_states" => t_h, "attention_mask" => t_m])
                .map_err(|e| format!("Qwen3 Backend 推理失败: {e}"))?
        } else {
            let t_h = Tensor::from_array(([1usize, be_seq_len, hidden_dim], be_hidden))
                .map_err(|e| format!("构造 backend hidden f32 失败: {e}"))?;
            let t_m = Tensor::from_array(([1usize, 1usize, be_seq_len, be_seq_len], mask_f32))
                .map_err(|e| format!("构造 backend mask f32 失败: {e}"))?;
            self.sess_be
                .run(ort::inputs!["hidden_states" => t_h, "attention_mask" => t_m])
                .map_err(|e| format!("Qwen3 Backend 推理失败: {e}"))?
        };

        let (out_shape, mut embd_vals) = extract_f32_or_f16(&be_outputs[0])?;
        let out_dim = *out_shape.last().unwrap_or(&0) as usize;
        if out_dim == 0 {
            return Err("Backend 输出维度为 0".into());
        }
        embd_vals.truncate(t_out * out_dim);
        Ok((embd_vals, t_out, out_dim))
    }

    fn decode_chunk(
        &mut self,
        audio_chunk: &[f32],
        language: &str,
        context: &str,
    ) -> Result<String, String> {
        let (audio_embd, n_aud, aud_dim) = self.encode_audio(audio_chunk)?;
        let n_embd = self.model.n_embd;
        if aud_dim != n_embd {
            return Err(format!(
                "音频编码维度 ({aud_dim}) 与 LLM 维度 ({n_embd}) 不一致"
            ));
        }

        // Build prompt tokens matching Qwen3-ASR exact template
        let sys_ctx = if context.trim().is_empty() {
            "You are a helpful assistant."
        } else {
            context.trim()
        };
        let mut prefix_tokens = Vec::with_capacity(64);
        prefix_tokens.push(self.id_im_start);
        prefix_tokens.extend(self.model.tokenize(&format!("system\n{sys_ctx}"), false, true));
        prefix_tokens.push(self.id_im_end);
        prefix_tokens.push(self.id_im_start);
        prefix_tokens.extend(self.model.tokenize("user\n", false, true));
        prefix_tokens.push(self.id_audio_start);

        let mapped_lang = map_qwen3_language(language);
        let suffix_head = match mapped_lang {
            Some(lang_name) => format!("assistant\nlanguage {lang_name}"),
            None => "assistant\n".to_string(),
        };
        let mut suffix_tokens = Vec::with_capacity(32);
        suffix_tokens.push(self.id_audio_end);
        suffix_tokens.push(self.id_im_end);
        suffix_tokens.push(self.id_im_start);
        suffix_tokens.extend(self.model.tokenize(&suffix_head, false, true));
        suffix_tokens.push(self.id_asr_text);

        let pre_embd = self.embd_table.lookup_tokens(&prefix_tokens);
        let suf_embd = self.embd_table.lookup_tokens(&suffix_tokens);

        let total_tokens = prefix_tokens.len() + n_aud + suffix_tokens.len();
        let mut full_embd = Vec::with_capacity(total_tokens * n_embd);
        full_embd.extend_from_slice(&pre_embd);
        full_embd.extend_from_slice(&audio_embd);
        full_embd.extend_from_slice(&suf_embd);

        // Qwen3 4-plane position encoding: [0..N, 0..N, 0..N, 0..0]
        let mut pos_arr = Vec::with_capacity(total_tokens * 4);
        for _ in 0..3 {
            for i in 0..total_tokens {
                pos_arr.push(i as LlamaPos);
            }
        }
        pos_arr.resize(total_tokens * 4, 0);

        // Safe decode with repetition loop abort & temperature escalation retry
        let mut temp = 0.4f32;
        let mut last_text = String::new();
        for attempt in 0..4 {
            let (text, aborted) =
                self.run_llm_decode(&full_embd, total_tokens, n_embd, &pos_arr, temp, attempt)?;
            last_text = text;
            if !aborted {
                break;
            }
            temp += 0.3;
        }

        // Qwen3-ASR sometimes emits `language Chinese<asr_text>实际文本` if language was auto
        let cleaned = strip_qwen3_header(&last_text);
        Ok(cleaned)
    }

    fn run_llm_decode(
        &self,
        full_embd: &[f32],
        total_tokens: usize,
        n_embd: usize,
        pos_arr: &[LlamaPos],
        temperature: f32,
        attempt: u32,
    ) -> Result<(String, bool), String> {
        self.ctx.clear_kv_cache();
        self.ctx
            .decode_embeddings(full_embd, total_tokens, n_embd, pos_arr)?;

        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| (d.subsec_nanos() ^ (attempt.wrapping_mul(2654435761))) as u32)
            .unwrap_or(42);
        let sampler = LlamaSampler::new(self.model.api(), temperature, seed);

        let mut token = sampler.sample(&self.ctx);
        let mut display_queue: VecDeque<LlamaToken> = VecDeque::new();
        let mut stable_tokens: Vec<LlamaToken> = Vec::new();
        let mut out_bytes: Vec<u8> = Vec::new();
        let mut aborted = false;

        for _ in 0..512 {
            if token == self.model.eos_token || token == self.id_im_end || token < 0 {
                break;
            }
            if self.ctx.decode_single_token(token) != 0 {
                break;
            }
            display_queue.push_back(token);
            if display_queue.len() > 5 {
                if let Some(ready) = display_queue.pop_front() {
                    stable_tokens.push(ready);
                    out_bytes.extend_from_slice(&self.model.token_to_bytes(ready));
                }
            }
            // Repetition loop detection
            if stable_tokens.len() > 15 {
                let tail = &stable_tokens[stable_tokens.len() - 15..];
                let uniq: HashSet<LlamaToken> = tail.iter().copied().collect();
                if uniq.len() <= 3 {
                    aborted = true;
                    break;
                }
            }
            token = sampler.sample(&self.ctx);
        }

        if !aborted {
            while let Some(ready) = display_queue.pop_front() {
                out_bytes.extend_from_slice(&self.model.token_to_bytes(ready));
            }
        }

        let text = String::from_utf8_lossy(&out_bytes).to_string();
        Ok((text, aborted))
    }
}

impl AsrEngine for Qwen3AsrEngine {
    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn transcribe(
        &mut self,
        audio_16k: &[f32],
        language: &str,
        context: &str,
    ) -> Result<AsrResult, String> {
        let t0 = Instant::now();
        if audio_16k.len() < 1600 {
            return Ok(AsrResult {
                text: String::new(),
                latency_sec: t0.elapsed().as_secs_f32(),
            });
        }

        let chunk_samples = CHUNK_SEC * 16_000;
        let overlap_samples = OVERLAP_SEC * 16_000;
        let text = if audio_16k.len() <= chunk_samples {
            self.decode_chunk(audio_16k, language, context)?
        } else {
            let stride = chunk_samples - overlap_samples;
            let mut merged = String::new();
            let mut offset = 0usize;
            while offset < audio_16k.len() {
                let end = (offset + chunk_samples).min(audio_16k.len());
                let piece = self.decode_chunk(&audio_16k[offset..end], language, context)?;
                if merged.is_empty() {
                    merged = piece;
                } else {
                    merged = merge_overlap_text(&merged, &piece);
                }
                if end == audio_16k.len() {
                    break;
                }
                offset += stride;
            }
            merged
        };

        Ok(AsrResult {
            text: text.trim().to_string(),
            latency_sec: t0.elapsed().as_secs_f32(),
        })
    }
}

fn extract_f32_or_f16(val: &ort::value::DynValue) -> Result<(Vec<i64>, Vec<f32>), String> {
    if let Ok((shape, slice)) = val.try_extract_tensor::<f32>() {
        return Ok((shape.iter().copied().collect(), slice.to_vec()));
    }
    if let Ok((shape, slice)) = val.try_extract_tensor::<f16>() {
        let f32s: Vec<f32> = slice.iter().map(|v| v.to_f32()).collect();
        return Ok((shape.iter().copied().collect(), f32s));
    }
    Err("不支持的 ONNX 输出张量数据类型".into())
}

fn map_qwen3_language(lang: &str) -> Option<&'static str> {
    match lang.trim().to_ascii_lowercase().as_str() {
        "" | "auto" => None,
        "zh" | "chinese" => Some("Chinese"),
        "en" | "english" => Some("English"),
        "ja" | "japanese" => Some("Japanese"),
        "ko" | "korean" => Some("Korean"),
        "yue" | "cantonese" => Some("Cantonese"),
        _ => None,
    }
}

fn strip_qwen3_header(text: &str) -> String {
    if let Some((_, after)) = text.split_once("<asr_text>") {
        return after.trim().to_string();
    }
    text.trim().to_string()
}

pub fn merge_overlap_text(prev: &str, next: &str) -> String {
    let p_chars: Vec<char> = prev.chars().collect();
    let n_chars: Vec<char> = next.chars().collect();
    let max_ov = p_chars.len().min(n_chars.len()).min(40);
    for k in (2..=max_ov).rev() {
        if p_chars[p_chars.len() - k..] == n_chars[..k] {
            let mut out = prev.to_string();
            let rest: String = n_chars[k..].iter().collect();
            out.push_str(&rest);
            return out;
        }
    }
    format!("{prev}{next}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_capture::resample_poly;
    use std::f32::consts::PI;

    #[test]
    fn whisper_mel_matches_python_reference() {
        let sig: Vec<f32> = (0..16_000)
            .map(|i| 0.25 * (2.0 * PI * 440.0 * i as f32 / 16_000.0).sin())
            .collect();
        let mel = WhisperMel::new();
        let (data, n_mels, t) = mel.extract(&sig);
        assert_eq!((n_mels, t), (128, 100));
        let mean = data.iter().sum::<f32>() / data.len() as f32;
        let var = data.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / data.len() as f32;
        let std = var.sqrt();
        let vals = [
            data[0 * t + 0],
            data[10 * t + 25],
            data[64 * t + 50],
            data[127 * t + 99],
            mean,
            std,
        ];
        let expected = [0.757005f32, -0.66516, -0.66516, -0.66516, -0.574658, 0.379302];
        for (a, b) in vals.iter().zip(expected.iter()) {
            assert!((a - b).abs() < 2e-4, "mel mismatch: got {a}, expected {b}");
        }
    }

    #[test]
    #[ignore = "requires local Qwen3-ASR model and runtime DLLs via env vars"]
    fn live_gpu_qwen3_end_to_end_verification() {
        let model_dir = std::path::PathBuf::from(
            std::env::var("CW_TEST_MODEL_DIR").expect("set CW_TEST_MODEL_DIR"),
        );
        let runtime_dir = std::path::PathBuf::from(
            std::env::var("CW_TEST_RUNTIME_DIR").expect("set CW_TEST_RUNTIME_DIR"),
        );
        let wav_path = std::path::PathBuf::from(
            std::env::var("CW_TEST_WAV").expect("set CW_TEST_WAV"),
        );

        // 1. Verify Q5_K GGUF dequantization matches Python gguf reference
        let gguf = model_dir.join("qwen3_asr_llm.gguf");
        let tbl = GgufEmbeddingTable::open(&gguf).expect("open gguf");
        let rows = tbl.lookup_tokens(&[0, 151644]);
        let d = tbl.n_embd();
        let r0 = &rows[0..d];
        let r1 = &rows[d..2 * d];
        let exp0 = [-0.017623f32, 0.01526, 0.005395, -0.00447, 0.025125, -0.027488];
        let exp1 = [-0.002222f32, 0.000868, 0.014773, -0.009946, 0.002413, 0.019408];
        for i in 0..6 {
            assert!(
                (r0[i] - exp0[i]).abs() < 2e-5,
                "row0[{i}] got={} exp={}",
                r0[i],
                exp0[i]
            );
            assert!(
                (r1[i] - exp1[i]).abs() < 2e-5,
                "row151644[{i}] got={} exp={}",
                r1[i],
                exp1[i]
            );
        }
        println!("Q5_K GGUF dequantization matches Python reference to <2e-5!");

        // 2. Load WAV (16-bit PCM) and resample to 16 kHz
        let raw = std::fs::read(&wav_path).expect("read wav");
        let sr = u32::from_le_bytes([raw[24], raw[25], raw[26], raw[27]]);
        let data_pos = raw
            .windows(4)
            .position(|w| w == b"data")
            .expect("wav data chunk")
            + 8;
        let pcm_raw: Vec<f32> = raw[data_pos..]
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
            .collect();
        let audio_16k = resample_poly(&pcm_raw, 16_000, sr);

        // 3. Load Qwen3-ASR engine on GPU and run two passes (cold + warm)
        let t_load = Instant::now();
        let mut eng = Qwen3AsrEngine::load("qwen3-asr-1.7b-q5", &model_dir, &runtime_dir, true)
            .expect("load Qwen3AsrEngine");
        println!("Model loaded & warmed up in {:.2}s", t_load.elapsed().as_secs_f32());

        let res1 = eng.transcribe(&audio_16k, "auto", "").expect("transcribe #1");
        println!("Pass 1 ({:.3}s): {}", res1.latency_sec, res1.text);
        let res2 = eng.transcribe(&audio_16k, "auto", "").expect("transcribe #2");
        println!("Pass 2 ({:.3}s): {}", res2.latency_sec, res2.text);
        assert!(
            res2.text.contains("同步会") || res2.text.contains("语音识别"),
            "Unexpected transcription: {}",
            res2.text
        );
    }
}
