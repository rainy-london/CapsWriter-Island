//! Native Rust Paraformer + Punct-CT-Transformer inference engine (pure CPU ONNX).
//! Zero `sherpa-onnx` dependency: directly drives `model.onnx` + `tokens.txt` for Paraformer
//! (with Kaldi 80-bin Fbank + LFR-7 + CMVN from ONNX metadata) and optional `punct/model.onnx`
//! (CT-Transformer sliding-window punctuation restoration).

use crate::asr::mel::ParaformerFbank;
use crate::asr::{build_ort_session, find_file_in_dir, AsrEngine, AsrResult};
use ort::session::Session;
use ort::value::Tensor;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

const CHUNK_SEC: usize = 30;
const OVERLAP_SEC: usize = 2;

struct PunctEngine {
    sess: Session,
    id2punct: Vec<String>,
    token2id: HashMap<String, i32>,
    unk_id: i32,
    dot_id: usize,
    comma_id: usize,
    quest_id: usize,
    underscore_id: usize,
}

impl PunctEngine {
    fn load(model_path: &Path, runtime_dir: &Path) -> Result<Self, String> {
        // CT-Transformer is tiny and variable-length: CPU is fastest & zero-VRAM.
        let (sess, _) = build_ort_session(runtime_dir, model_path, false)?;
        let meta = sess
            .metadata()
            .map_err(|e| format!("读取标点模型元数据失败: {e}"))?;

        let punct_raw = meta
            .custom("punctuations")
            .ok_or_else(|| "标点模型缺少 punctuations 元数据".to_string())?;
        let id2punct: Vec<String> = punct_raw.split('|').map(|s| s.to_string()).collect();

        let tokens_raw = meta
            .custom("tokens")
            .ok_or_else(|| "标点模型缺少 tokens 元数据".to_string())?;
        let mut token2id = HashMap::with_capacity(280_000);
        for (i, tok) in tokens_raw.split('|').enumerate() {
            token2id.entry(tok.to_string()).or_insert(i as i32);
        }

        let unk_sym = meta.custom("unk_symbol").unwrap_or_else(|| "<unk>".into());
        let unk_id = *token2id.get(&unk_sym).unwrap_or(&0);

        let find_p = |sym: &str| id2punct.iter().position(|p| p == sym).unwrap_or(0);
        let dot_id = find_p("。");
        let comma_id = find_p("，");
        let quest_id = find_p("？");
        let underscore_id = find_p("_");
        drop(meta);

        Ok(Self {
            sess,
            id2punct,
            token2id,
            unk_id,
            dot_id,
            comma_id,
            quest_id,
            underscore_id,
        })
    }

    fn punctuate(&mut self, text: &str) -> String {
        let orig_tokens = split_punct_tokens(text);
        if orig_tokens.is_empty() {
            return String::new();
        }

        let ids: Vec<i32> = orig_tokens
            .iter()
            .map(|t| {
                self.token2id
                    .get(t)
                    .or_else(|| self.token2id.get(&t.to_ascii_lowercase()))
                    .copied()
                    .unwrap_or(self.unk_id)
            })
            .collect();

        let segment_size = 80usize;
        let max_len = 200usize;
        let num_segments = (ids.len() + segment_size - 1) / segment_size;
        let mut punct_preds: Vec<usize> = Vec::with_capacity(ids.len());
        let mut last: Option<usize> = None;

        for seg_idx in 0..num_segments {
            let this_start = last.unwrap_or(seg_idx * segment_size);
            let this_end = ((seg_idx + 1) * segment_size).min(ids.len());
            if this_start >= this_end {
                continue;
            }
            let slice = &ids[this_start..this_end];
            let slen = slice.len();

            let Ok(mut out) = self.run_window(slice) else {
                // On unexpected error, fall back to original text cleanly
                return text.to_string();
            };

            let mut dot_index: Option<usize> = None;
            let mut comma_index: Option<usize> = None;
            if out.len() > 2 {
                for k in (2..out.len()).rev() {
                    if out[k] == self.dot_id || out[k] == self.quest_id {
                        dot_index = Some(k);
                        break;
                    }
                    if comma_index.is_none() && out[k] == self.comma_id {
                        comma_index = Some(k);
                    }
                }
            }

            if dot_index.is_none() && slen >= max_len {
                if let Some(ci) = comma_index {
                    dot_index = Some(ci);
                    out[ci] = self.dot_id;
                }
            }

            if dot_index.is_none() {
                if last.is_none() {
                    last = Some(this_start);
                }
                if seg_idx + 1 == num_segments {
                    dot_index = Some(slen - 1);
                }
            } else if let Some(di) = dot_index {
                last = Some(this_start + di + 1);
            }

            if let Some(di) = dot_index {
                punct_preds.extend_from_slice(&out[..=di]);
            }
        }

        // Reconstruct preserving original input tokens (protects OOV tech terms & casing)
        let mut out_str = String::with_capacity(text.len() + 16);
        let mut prev_ascii = false;
        for (i, tok) in orig_tokens.iter().enumerate() {
            let cur_ascii = tok.as_bytes().first().map(|b| b.is_ascii()).unwrap_or(false);
            if i > 0 && prev_ascii && cur_ascii {
                out_str.push(' ');
            }
            out_str.push_str(tok);
            let mut ended_with_punc = false;
            if let Some(&pid) = punct_preds.get(i) {
                if pid != self.underscore_id && pid < self.id2punct.len() {
                    let sym = &self.id2punct[pid];
                    if sym != "_" && sym != "<unk>" {
                        out_str.push_str(sym);
                        ended_with_punc = true;
                    }
                }
            }
            prev_ascii = cur_ascii && !ended_with_punc;
        }
        out_str
    }

    fn run_window(&mut self, ids: &[i32]) -> Result<Vec<usize>, String> {
        let len = ids.len();
        let t_in = Tensor::from_array(([1usize, len], ids.to_vec()))
            .map_err(|e| format!("构造标点 inputs 失败: {e}"))?;
        let t_len = Tensor::from_array(([1usize], vec![len as i32]))
            .map_err(|e| format!("构造标点 text_lengths 失败: {e}"))?;

        let outputs = self
            .sess
            .run(ort::inputs!["inputs" => t_in, "text_lengths" => t_len])
            .map_err(|e| format!("标点模型推理失败: {e}"))?;

        let (shape, logits) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| format!("提取标点输出失败: {e}"))?;
        if shape.len() < 3 {
            return Err(format!("标点输出维度异常: {:?}", shape));
        }
        let seq_len = shape[1] as usize;
        let n_cls = shape[2] as usize;
        let mut preds = Vec::with_capacity(seq_len);
        for t in 0..seq_len {
            let row = &logits[t * n_cls..(t + 1) * n_cls];
            let mut best_id = 0usize;
            let mut best_val = f32::NEG_INFINITY;
            for (c, &v) in row.iter().enumerate() {
                if v > best_val {
                    best_val = v;
                    best_id = c;
                }
            }
            preds.push(best_id);
        }
        Ok(preds)
    }
}

pub struct ParaformerEngine {
    model_id: String,
    fbank: ParaformerFbank,
    sess: Session,
    neg_mean: Vec<f32>,
    inv_stddev: Vec<f32>,
    tokens: Vec<String>,
    punct: Option<PunctEngine>,
}

impl ParaformerEngine {
    pub fn load(
        model_id: &str,
        model_dir: &Path,
        runtime_dir: &Path,
        _use_gpu: bool,
    ) -> Result<Self, String> {
        let (asr_model_path, tokens_path, punct_model_path) = resolve_paraformer_paths(model_dir)?;

        // Paraformer dynamic-length CIF runs fastest and zero-VRAM on CPU (matching upstream default)
        let (sess, _) = build_ort_session(runtime_dir, &asr_model_path, false)?;
        let meta = sess
            .metadata()
            .map_err(|e| format!("读取 Paraformer 元数据失败: {e}"))?;

        let neg_mean = parse_csv_f32(
            &meta
                .custom("neg_mean")
                .ok_or_else(|| "Paraformer 模型缺少 neg_mean 元数据".to_string())?,
        );
        let inv_stddev = parse_csv_f32(
            &meta
                .custom("inv_stddev")
                .ok_or_else(|| "Paraformer 模型缺少 inv_stddev 元数据".to_string())?,
        );
        if neg_mean.len() != 560 || inv_stddev.len() != 560 {
            return Err(format!(
                "Paraformer CMVN 维度异常: neg_mean={}, inv_stddev={}",
                neg_mean.len(),
                inv_stddev.len()
            ));
        }
        drop(meta);

        let tokens_str =
            fs::read_to_string(&tokens_path).map_err(|e| format!("读取 tokens.txt 失败: {e}"))?;
        let tokens: Vec<String> = tokens_str
            .lines()
            .map(|line| {
                line.split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_string()
            })
            .collect();
        if tokens.len() < 100 {
            return Err("Paraformer tokens.txt 词表异常".into());
        }

        let punct = match punct_model_path {
            Some(p) => PunctEngine::load(&p, runtime_dir).ok(),
            None => None,
        };

        Ok(Self {
            model_id: model_id.to_string(),
            fbank: ParaformerFbank::new(),
            sess,
            neg_mean,
            inv_stddev,
            tokens,
            punct,
        })
    }

    fn decode_chunk(&mut self, audio_16k: &[f32]) -> Result<String, String> {
        let (lfr, t_lfr) =
            self.fbank
                .extract_lfr_cmvn(audio_16k, &self.neg_mean, &self.inv_stddev);
        if t_lfr == 0 {
            return Ok(String::new());
        }

        let t_speech = Tensor::from_array(([1usize, t_lfr, 560usize], lfr))
            .map_err(|e| format!("构造 Paraformer speech tensor 失败: {e}"))?;
        let t_len = Tensor::from_array(([1usize], vec![t_lfr as i32]))
            .map_err(|e| format!("构造 Paraformer speech_lengths tensor 失败: {e}"))?;

        let outputs = self
            .sess
            .run(ort::inputs!["speech" => t_speech, "speech_lengths" => t_len])
            .map_err(|e| format!("Paraformer 推理失败: {e}"))?;

        let (l_shape, logits) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| format!("提取 Paraformer logits 失败: {e}"))?;
        if l_shape.len() < 3 {
            return Err(format!("Paraformer logits 维度异常: {:?}", l_shape));
        }
        let max_len = l_shape[1] as usize;
        let vocab_size = l_shape[2] as usize;

        let n_tok = outputs[1]
            .try_extract_tensor::<i32>()
            .ok()
            .and_then(|(_, d)| d.first().copied())
            .map(|n| (n.max(0) as usize).min(max_len))
            .unwrap_or(max_len);

        let mut raw_tokens: Vec<String> = Vec::with_capacity(n_tok);
        for t in 0..n_tok {
            let row = &logits[t * vocab_size..(t + 1) * vocab_size];
            let mut best_id = 0usize;
            let mut best_val = f32::NEG_INFINITY;
            for (v_id, &val) in row.iter().enumerate() {
                if val > best_val {
                    best_val = val;
                    best_id = v_id;
                }
            }
            if let Some(tok) = self.tokens.get(best_id) {
                if tok == "</s>" {
                    break;
                }
                if matches!(tok.as_str(), "" | "<blank>" | "<s>" | "<unk>" | "\"<unk>\"") {
                    continue;
                }
                raw_tokens.push(tok.clone());
            }
        }

        Ok(merge_paraformer_bpe(&raw_tokens))
    }
}

impl AsrEngine for ParaformerEngine {
    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn transcribe(
        &mut self,
        audio_16k: &[f32],
        _language: &str,
        _context: &str,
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

        let mut text = if audio_16k.len() <= chunk_samples {
            self.decode_chunk(audio_16k)?
        } else {
            let step = chunk_samples - overlap_samples;
            let mut merged = String::new();
            let mut start = 0usize;
            while start < audio_16k.len() {
                let end = (start + chunk_samples).min(audio_16k.len());
                let seg = self.decode_chunk(&audio_16k[start..end])?;
                if !seg.is_empty() {
                    merged = merge_overlap(&merged, &seg);
                }
                if end == audio_16k.len() {
                    break;
                }
                start += step;
            }
            merged
        };

        if !text.is_empty() {
            if let Some(ref mut punct) = self.punct {
                text = punct.punctuate(&text);
            }
        }

        Ok(AsrResult {
            text: text.trim().to_string(),
            latency_sec: t0.elapsed().as_secs_f32(),
        })
    }
}

fn resolve_paraformer_paths(model_dir: &Path) -> Result<(PathBuf, PathBuf, Option<PathBuf>), String> {
    // Preferred two-subdir layout produced by Model Manager: `asr/model.onnx`, `asr/tokens.txt`, `punct/model.onnx`
    let asr_sub = model_dir.join("asr");
    let punct_sub = model_dir.join("punct");

    let (asr_model, tokens) = if asr_sub.is_dir() {
        let m = find_file_in_dir(&asr_sub, "model.onnx")
            .ok_or_else(|| "缺少 Paraformer asr/model.onnx".to_string())?;
        let t = find_file_in_dir(&asr_sub, "tokens.txt")
            .ok_or_else(|| "缺少 Paraformer asr/tokens.txt".to_string())?;
        (m, t)
    } else {
        // Fallback: user imported flat Paraformer directory directly
        let t = find_file_in_dir(model_dir, "tokens.txt")
            .ok_or_else(|| "缺少 Paraformer tokens.txt".to_string())?;
        let m = t
            .parent()
            .map(|p| p.join("model.onnx"))
            .filter(|p| p.is_file())
            .or_else(|| find_file_in_dir(model_dir, "model.onnx"))
            .ok_or_else(|| "缺少 Paraformer model.onnx".to_string())?;
        (m, t)
    };

    let punct_model = if punct_sub.is_dir() {
        find_file_in_dir(&punct_sub, "model.onnx")
    } else {
        find_file_in_dir(model_dir, "punct_model.onnx")
    };

    Ok((asr_model, tokens, punct_model))
}

fn parse_csv_f32(s: &str) -> Vec<f32> {
    s.split(',')
        .filter_map(|p| p.trim().parse::<f32>().ok())
        .collect()
}

/// Merge Paraformer `@@` BPE subwords and insert clean spaces at English/CJK boundaries.
fn merge_paraformer_bpe(tokens: &[String]) -> String {
    let mut merged: Vec<(String, bool)> = Vec::with_capacity(tokens.len());
    let mut bpe_buf = String::new();
    let mut ascii_buf = String::new();

    let flush_ascii = |buf: &mut String, out: &mut Vec<(String, bool)>| {
        if !buf.is_empty() {
            out.push((std::mem::take(buf), true));
        }
    };

    for tok in tokens {
        if let Some(stem) = tok.strip_suffix("@@") {
            flush_ascii(&mut ascii_buf, &mut merged);
            bpe_buf.push_str(stem);
        } else if !bpe_buf.is_empty() {
            flush_ascii(&mut ascii_buf, &mut merged);
            bpe_buf.push_str(tok);
            merged.push((std::mem::take(&mut bpe_buf), true));
        } else if tok.len() == 1 && tok.as_bytes()[0].is_ascii_alphabetic() {
            ascii_buf.push_str(tok);
        } else {
            flush_ascii(&mut ascii_buf, &mut merged);
            let is_eng = tok
                .as_bytes()
                .first()
                .map(|b| b.is_ascii_alphabetic())
                .unwrap_or(false);
            merged.push((tok.clone(), is_eng));
        }
    }
    flush_ascii(&mut ascii_buf, &mut merged);
    if !bpe_buf.is_empty() {
        merged.push((bpe_buf, true));
    }

    let mut out = String::new();
    for (i, (text, is_eng)) in merged.iter().enumerate() {
        if i > 0 {
            let prev_eng = merged[i - 1].1;
            if *is_eng && prev_eng {
                out.push(' ');
            } else if (*is_eng && !prev_eng) || (!*is_eng && prev_eng) {
                out.push(' ');
            }
        }
        out.push_str(text);
    }
    out
}

/// Split text into CJK single characters and contiguous ASCII tokens for CT-Transformer.
fn split_punct_tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in text.split_whitespace() {
        let mut ascii_word = String::new();
        for ch in part.chars() {
            if ch.is_ascii() {
                ascii_word.push(ch);
            } else {
                if !ascii_word.is_empty() {
                    out.push(std::mem::take(&mut ascii_word));
                }
                out.push(ch.to_string());
            }
        }
        if !ascii_word.is_empty() {
            out.push(ascii_word);
        }
    }
    out
}

fn merge_overlap(prev: &str, next: &str) -> String {
    if prev.is_empty() {
        return next.to_string();
    }
    if next.is_empty() {
        return prev.to_string();
    }
    let pc: Vec<char> = prev.chars().collect();
    let nc: Vec<char> = next.chars().collect();
    let max_k = pc.len().min(nc.len()).min(12);
    for k in (2..=max_k).rev() {
        if pc[pc.len() - k..] == nc[..k] {
            let mut out = prev.to_string();
            for &c in &nc[k..] {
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
    fn bpe_merge_and_punct_token_splitting_work_cleanly() {
        let toks: Vec<String> = vec!["今", "天", "用", "and@@", "roid", "手", "机", "测", "试"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(merge_paraformer_bpe(&toks), "今天用 android 手机测试");

        let ptoks = split_punct_tokens("你好吗how are you我很好");
        assert_eq!(
            ptoks,
            vec!["你", "好", "吗", "how", "are", "you", "我", "很", "好"]
        );
    }

    #[test]
    #[ignore = "requires local Paraformer + Punct-CT-Transformer models and runtime DLLs via env vars"]
    fn live_cpu_paraformer_and_punct_e2e_verification() {
        let asr_dir =
            PathBuf::from(std::env::var("CW_TEST_PF_ASR_DIR").expect("set CW_TEST_PF_ASR_DIR"));
        let punct_dir = PathBuf::from(
            std::env::var("CW_TEST_PF_PUNCT_DIR").expect("set CW_TEST_PF_PUNCT_DIR"),
        );
        let runtime_dir =
            PathBuf::from(std::env::var("CW_TEST_RUNTIME_DIR").expect("set CW_TEST_RUNTIME_DIR"));
        let wav_path = PathBuf::from(std::env::var("CW_TEST_WAV").expect("set CW_TEST_WAV"));

        // Stage combined asr/ + punct/ layout in temp dir via hard links
        let tmp_model = std::env::temp_dir().join(format!("cw_pf_e2e_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_model);
        fs::create_dir_all(tmp_model.join("asr")).unwrap();
        fs::create_dir_all(tmp_model.join("punct")).unwrap();

        let src_asr = find_file_in_dir(&asr_dir, "model.onnx").unwrap();
        let src_tok = find_file_in_dir(&asr_dir, "tokens.txt").unwrap();
        let src_punc = find_file_in_dir(&punct_dir, "model.onnx").unwrap();
        let _ = fs::hard_link(&src_asr, tmp_model.join("asr/model.onnx"))
            .or_else(|_| fs::copy(&src_asr, tmp_model.join("asr/model.onnx")).map(|_| ()));
        let _ = fs::hard_link(&src_tok, tmp_model.join("asr/tokens.txt"))
            .or_else(|_| fs::copy(&src_tok, tmp_model.join("asr/tokens.txt")).map(|_| ()));
        let _ = fs::hard_link(&src_punc, tmp_model.join("punct/model.onnx"))
            .or_else(|_| fs::copy(&src_punc, tmp_model.join("punct/model.onnx")).map(|_| ()));

        let wav_bytes = fs::read(&wav_path).unwrap();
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
            ParaformerEngine::load("paraformer", &tmp_model, &runtime_dir, false).unwrap();
        eprintln!(
            "[Paraformer-E2E] Loaded (with CT-Transformer punct) in {:.2}s",
            t0.elapsed().as_secs_f32()
        );
        let res = eng.transcribe(&samples, "auto", "").unwrap();
        eprintln!(
            "[Paraformer-E2E] Result ({:.3}s): {}",
            res.latency_sec, res.text
        );
        let _ = fs::remove_dir_all(&tmp_model);
        assert!(
            res.text.contains("同步会") && (res.text.contains('，') || res.text.contains('。')),
            "unexpected punctuated text: {}",
            res.text
        );
    }
}
