//! Native Rust Fun-ASR-Nano-GGUF inference engine:
//! 80-bin HTK Mel + 7-frame LFR (560-dim) -> ONNX Encoder-Adaptor (DirectML/CPU)
//! -> GGUF prompt embedding splice -> llama.cpp Vulkan/CPU decoder with repetition abort & retry.

use crate::asr::gguf_embd::GgufEmbeddingTable;
use crate::asr::llama_ffi::{LlamaContext, LlamaModel, LlamaPos, LlamaSampler, LlamaToken};
use crate::asr::mel::SenseVoiceMel;
use crate::asr::{
    build_ort_session, extract_f32_or_f16, find_file_in_dir, session_first_input_is_f16,
    AsrEngine, AsrResult,
};
use half::f16;
use ort::session::Session;
use ort::value::Tensor;
use std::collections::HashSet;
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const DML_PAD_SEC: usize = 30;
const CHUNK_SEC: usize = 45;
const OVERLAP_SEC: usize = 3;

pub struct FunAsrNanoEngine {
    model_id: String,
    mel: SenseVoiceMel,
    sess_enc: Session,
    enc_is_f16: bool,
    active_dml: bool,
    dml_target_t_lfr: usize,

    // Drop order matters: ctx must drop BEFORE model!
    ctx: LlamaContext,
    model: LlamaModel,
    embd_table: GgufEmbeddingTable,
}

impl FunAsrNanoEngine {
    pub fn load(
        model_id: &str,
        model_dir: &Path,
        runtime_dir: &Path,
        use_gpu: bool,
    ) -> Result<Self, String> {
        let enc_path = find_file_in_dir(model_dir, "Fun-ASR-Nano-Encoder-Adaptor.fp16.onnx")
            .ok_or_else(|| "缺少 Fun-ASR-Nano-Encoder-Adaptor.fp16.onnx".to_string())?;
        let gguf_path = find_file_in_dir(model_dir, "Fun-ASR-Nano-Decoder.q5_k.gguf")
            .ok_or_else(|| "缺少 Fun-ASR-Nano-Decoder.q5_k.gguf".to_string())?;

        let (sess_enc, active_dml) = build_ort_session(runtime_dir, &enc_path, use_gpu)?;
        let enc_is_f16 = session_first_input_is_f16(&sess_enc);
        let dml_target_t_lfr = ((DML_PAD_SEC * 100 + 5) / 6) + 1;

        let embd_table = GgufEmbeddingTable::open(&gguf_path)?;
        let model = LlamaModel::load(runtime_dir, &gguf_path, use_gpu)?;
        let ctx = LlamaContext::new(&model, 2048, 2048)?;

        let mut engine = Self {
            model_id: model_id.to_string(),
            mel: SenseVoiceMel::new(),
            sess_enc,
            enc_is_f16,
            active_dml,
            dml_target_t_lfr,
            ctx,
            model,
            embd_table,
        };

        // Warmup encoder + Vulkan LLM once so the first user utterance has minimal latency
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
        let (lfr_feat, actual_t_lfr) = self.mel.extract_lfr(audio_16k);
        if actual_t_lfr == 0 {
            return Err("音频过短，无法提取梅尔特征".into());
        }

        let target_t_lfr = if self.active_dml {
            self.dml_target_t_lfr
        } else {
            ((100 + 5) / 6) + 1 // 1s minimum on CPU
        };

        let (t_in, lfr_in, mask_in) = if actual_t_lfr < target_t_lfr {
            let mut padded = vec![0.0f32; target_t_lfr * 560];
            padded[..actual_t_lfr * 560].copy_from_slice(&lfr_feat);
            let mut mask = vec![0.0f32; target_t_lfr];
            for v in &mut mask[..actual_t_lfr] {
                *v = 1.0;
            }
            (target_t_lfr, padded, mask)
        } else {
            (actual_t_lfr, lfr_feat, vec![1.0f32; actual_t_lfr])
        };

        let outputs = if self.enc_is_f16 {
            let lfr_f16: Vec<f16> = lfr_in.iter().map(|&v| f16::from_f32(v)).collect();
            let mask_f16: Vec<f16> = mask_in.iter().map(|&v| f16::from_f32(v)).collect();
            let t_lfr = Tensor::from_array(([1usize, t_in, 560usize], lfr_f16))
                .map_err(|e| format!("构造 Fun-ASR lfr_feat f16 失败: {e}"))?;
            let t_mask = Tensor::from_array(([1usize, t_in], mask_f16))
                .map_err(|e| format!("构造 Fun-ASR mask f16 失败: {e}"))?;
            self.sess_enc
                .run(ort::inputs!["lfr_feat" => t_lfr, "mask" => t_mask])
                .map_err(|e| format!("Fun-ASR-Nano Encoder 推理失败: {e}"))?
        } else {
            let t_lfr = Tensor::from_array(([1usize, t_in, 560usize], lfr_in))
                .map_err(|e| format!("构造 Fun-ASR lfr_feat f32 失败: {e}"))?;
            let t_mask = Tensor::from_array(([1usize, t_in], mask_in))
                .map_err(|e| format!("构造 Fun-ASR mask f32 失败: {e}"))?;
            self.sess_enc
                .run(ort::inputs!["lfr_feat" => t_lfr, "mask" => t_mask])
                .map_err(|e| format!("Fun-ASR-Nano Encoder 推理失败: {e}"))?
        };

        if outputs.len() < 2 {
            return Err(format!(
                "Fun-ASR-Nano Encoder 输出数量不足: {}",
                outputs.len()
            ));
        }

        let (shape, mut adaptor_vals) = extract_f32_or_f16(&outputs[1])?;
        if shape.len() < 3 {
            return Err(format!("Fun-ASR-Nano Adaptor 输出维度异常: {:?}", shape));
        }
        let avail_frames = shape[1] as usize;
        let out_dim = shape[2] as usize;

        // Exact valid output length matching FunASR Adaptor Conv downsampling
        let t_mel_valid = (audio_16k.len() / 160) + 1;
        let t_lfr_valid = (t_mel_valid + 5) / 6;
        let olens_1 = 1 + ((t_lfr_valid as isize - 3 + 2).div_euclid(2)).max(0) as usize;
        let target_len = ((1 + ((olens_1 as isize - 3 + 2).div_euclid(2)).max(0) as usize)
            .saturating_sub(1)
            / 2
            + 1)
        .clamp(1, avail_frames);

        adaptor_vals.truncate(target_len * out_dim);
        Ok((adaptor_vals, target_len, out_dim))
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
                "Fun-ASR 音频编码维度 ({aud_dim}) 与 LLM 维度 ({n_embd}) 不一致"
            ));
        }

        let mut prefix_prompt = String::from(
            "<|im_start|>system\nYou are a helpful assistant.<|im_end|>\n<|im_start|>user\n",
        );
        if !context.trim().is_empty() {
            prefix_prompt.push_str("请结合上下文信息，更加准确地完成语音转写任务。\n\n\n");
            prefix_prompt.push_str("**上下文信息：**");
            prefix_prompt.push_str(context.trim());
            prefix_prompt.push_str("\n\n\n");
        }
        match map_funasr_language(language) {
            Some(lang_zh) => {
                prefix_prompt.push_str("语音转写成");
                prefix_prompt.push_str(lang_zh);
                prefix_prompt.push('：');
            }
            None => prefix_prompt.push_str("语音转写："),
        }
        let suffix_prompt = "<|im_end|>\n<|im_start|>assistant\n";

        let prefix_tokens = self.model.tokenize(&prefix_prompt, false, true);
        let suffix_tokens = self.model.tokenize(suffix_prompt, false, true);

        let pre_embd = self.embd_table.lookup_tokens(&prefix_tokens);
        let suf_embd = self.embd_table.lookup_tokens(&suffix_tokens);

        let total_tokens = prefix_tokens.len() + n_aud + suffix_tokens.len();
        let mut full_embd = Vec::with_capacity(total_tokens * n_embd);
        full_embd.extend_from_slice(&pre_embd);
        full_embd.extend_from_slice(&audio_embd);
        full_embd.extend_from_slice(&suf_embd);

        let mut last_text = String::new();
        let mut temp = 0.0f32;
        for retry in 0..4 {
            let seed = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.subsec_nanos() ^ (retry as u32 * 7919))
                .unwrap_or(42);
            let (text, aborted) =
                self.run_llm_decode(&full_embd, total_tokens, n_embd, temp, seed)?;
            last_text = text;
            if !aborted {
                break;
            }
            temp = if retry == 0 { 0.35 } else { (temp + 0.3).min(1.5) };
        }

        Ok(last_text.trim().to_string())
    }

    fn run_llm_decode(
        &mut self,
        full_embd: &[f32],
        n_input: usize,
        n_embd: usize,
        temperature: f32,
        seed: u32,
    ) -> Result<(String, bool), String> {
        self.ctx.clear_kv_cache();
        let pos_arr: Vec<LlamaPos> = (0..n_input as LlamaPos).collect();
        self.ctx
            .decode_embeddings(full_embd, n_input, n_embd, &pos_arr)?;

        let eos = self.model.eos_token;
        let stop_tokens = [151643i32, 151645i32, eos];
        let sampler = LlamaSampler::new(self.model.api(), temperature, seed);

        let max_gen = 512usize;
        let mut gen_tokens: Vec<LlamaToken> = Vec::with_capacity(64);
        let mut out_bytes: Vec<u8> = Vec::with_capacity(256);
        let mut aborted = false;

        for _ in 0..max_gen {
            let tok = sampler.sample(&self.ctx);
            if tok < 0 || stop_tokens.contains(&tok) {
                break;
            }
            if self.ctx.decode_single_token(tok) != 0 {
                break;
            }
            gen_tokens.push(tok);
            let piece = self.model.token_to_bytes(tok);
            out_bytes.extend_from_slice(&piece);

            // Repetition loop breaker (same safety net as upstream Fun-ASR-GGUF)
            if gen_tokens.len() >= 30 {
                let tail: HashSet<LlamaToken> =
                    gen_tokens[gen_tokens.len() - 30..].iter().copied().collect();
                if tail.len() <= 3 {
                    aborted = true;
                    break;
                }
            }
        }

        let text = String::from_utf8_lossy(&out_bytes).into_owned();
        Ok((text, aborted))
    }
}

impl AsrEngine for FunAsrNanoEngine {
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
            let step = chunk_samples - overlap_samples;
            let mut merged = String::new();
            let mut start = 0usize;
            while start < audio_16k.len() {
                let end = (start + chunk_samples).min(audio_16k.len());
                let seg = self.decode_chunk(&audio_16k[start..end], language, context)?;
                if !seg.is_empty() {
                    merged = merge_overlap_text(&merged, &seg);
                }
                if end == audio_16k.len() {
                    break;
                }
                start += step;
            }
            merged
        };

        Ok(AsrResult {
            text,
            latency_sec: t0.elapsed().as_secs_f32(),
        })
    }
}

fn map_funasr_language(lang: &str) -> Option<&'static str> {
    match lang.trim().to_ascii_lowercase().as_str() {
        "" | "auto" => None,
        "zh" | "chinese" | "中文" => Some("中文"),
        "en" | "english" | "英文" => Some("英文"),
        "ja" | "japanese" | "日文" => Some("日文"),
        "yue" | "cantonese" | "粤语" => Some("粤语"),
        _ => None,
    }
}

fn merge_overlap_text(prev: &str, next: &str) -> String {
    if prev.is_empty() {
        return next.to_string();
    }
    if next.is_empty() {
        return prev.to_string();
    }
    let prev_chars: Vec<char> = prev.chars().collect();
    let next_chars: Vec<char> = next.chars().collect();
    let max_k = prev_chars.len().min(next_chars.len()).min(18);
    for k in (2..=max_k).rev() {
        if prev_chars[prev_chars.len() - k..] == next_chars[..k] {
            let mut out = prev.to_string();
            for &c in &next_chars[k..] {
                out.push(c);
            }
            return out;
        }
    }
    format!("{prev}{next}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires local Fun-ASR-Nano-GGUF model and runtime DLLs via env vars"]
    fn live_gpu_fun_asr_nano_e2e_verification() {
        let model_dir = Path::new(
            &std::env::var("CW_TEST_FUNASR_DIR").expect("set CW_TEST_FUNASR_DIR"),
        )
        .to_path_buf();
        let runtime_dir = Path::new(
            &std::env::var("CW_TEST_RUNTIME_DIR").expect("set CW_TEST_RUNTIME_DIR"),
        )
        .to_path_buf();
        let wav_path = Path::new(&std::env::var("CW_TEST_WAV").expect("set CW_TEST_WAV"))
            .to_path_buf();

        let wav_bytes = std::fs::read(&wav_path).unwrap();
        let mut pos = 12usize;
        let mut samples = Vec::new();
        while pos + 8 <= wav_bytes.len() {
            let id = &wav_bytes[pos..pos + 4];
            let sz = u32::from_le_bytes(wav_bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
            if id == b"data" {
                for chunk in wav_bytes[pos + 8..(pos + 8 + sz).min(wav_bytes.len())].chunks_exact(2)
                {
                    let v = i16::from_le_bytes([chunk[0], chunk[1]]);
                    samples.push(v as f32 / 32768.0);
                }
                break;
            }
            pos += 8 + sz;
        }

        let t0 = Instant::now();
        let mut eng =
            FunAsrNanoEngine::load("fun-asr-nano", &model_dir, &runtime_dir, true).unwrap();
        eprintln!(
            "[FunASR-E2E] Loaded in {:.2}s",
            t0.elapsed().as_secs_f32()
        );
        let res = eng.transcribe(&samples, "auto", "").unwrap();
        eprintln!(
            "[FunASR-E2E] Result ({:.3}s): {}",
            res.latency_sec, res.text
        );
        assert!(
            res.text.contains("同步会") || res.text.contains("语音识别"),
            "unexpected text: {}",
            res.text
        );
    }
}
