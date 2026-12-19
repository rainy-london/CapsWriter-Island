//! Native Rust SenseVoice-Small pure-ONNX inference engine (CPU / DirectML).
//! Zero C++ SentencePiece dependency: includes a compact pure-Rust protobuf vocab parser.

use crate::asr::mel::SenseVoiceMel;
use crate::asr::qwen3::merge_overlap_text;
use crate::asr::{
    build_ort_session, find_file_in_dir, session_first_input_is_f16, AsrEngine, AsrResult,
};
use half::f16;
use ort::session::Session;
use ort::value::Tensor;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Instant;

const DML_PAD_SEC: usize = 30;
const CHUNK_SEC: usize = 40;
const OVERLAP_SEC: usize = 5;

pub struct SenseVoiceEngine {
    model_id: String,
    mel: SenseVoiceMel,
    sess_enc: Session,
    sess_dec: Session,
    enc_is_f16: bool,
    dec_is_f16: bool,
    active_dml: bool,
    fixed_len: usize,
    lid_dict: HashMap<String, i64>,
    textnorm_dict: HashMap<String, i64>,
    vocab: Vec<String>,
}

impl SenseVoiceEngine {
    pub fn load(
        model_id: &str,
        model_dir: &Path,
        runtime_dir: &Path,
        use_gpu: bool,
    ) -> Result<Self, String> {
        let enc_path = find_file_in_dir(model_dir, "SenseVoice-Encoder.fp16.onnx")
            .or_else(|| find_file_in_dir(model_dir, "SenseVoice-Encoder.onnx"))
            .ok_or_else(|| "缺少 SenseVoice-Encoder ONNX 文件".to_string())?;
        let dec_path = find_file_in_dir(model_dir, "SenseVoice-CTC.fp16.onnx")
            .or_else(|| find_file_in_dir(model_dir, "SenseVoice-CTC.onnx"))
            .ok_or_else(|| "缺少 SenseVoice-CTC ONNX 文件".to_string())?;
        let tok_path = find_file_in_dir(model_dir, "tokenizer.bpe.model")
            .ok_or_else(|| "缺少 tokenizer.bpe.model".to_string())?;

        let vocab = parse_sentencepiece_vocab(&tok_path)?;
        let (sess_enc, dml_enc) = build_ort_session(runtime_dir, &enc_path, use_gpu)?;
        let (sess_dec, dml_dec) = build_ort_session(runtime_dir, &dec_path, use_gpu)?;
        let enc_is_f16 = session_first_input_is_f16(&sess_enc);
        let dec_is_f16 = session_first_input_is_f16(&sess_dec);
        let active_dml = dml_enc && dml_dec;

        let (lid_dict, textnorm_dict) = read_sensevoice_metadata(&sess_enc);

        let mut eng = Self {
            model_id: model_id.to_string(),
            mel: SenseVoiceMel::new(),
            sess_enc,
            sess_dec,
            enc_is_f16,
            dec_is_f16,
            active_dml,
            fixed_len: DML_PAD_SEC * 17,
            lid_dict,
            textnorm_dict,
            vocab,
        };

        if eng.active_dml {
            let dummy = vec![0.0f32; eng.fixed_len * 560];
            let _ = eng.decode_lfr_chunk(&dummy, eng.fixed_len, "auto");
        }

        Ok(eng)
    }

    fn decode_lfr_chunk(
        &mut self,
        lfr_feat: &[f32],
        t_valid: usize,
        language: &str,
    ) -> Result<String, String> {
        if t_valid == 0 {
            return Ok(String::new());
        }

        let lid_key = map_sv_lang(language);
        let lid_idx = *self.lid_dict.get(lid_key).unwrap_or(&0);
        let itn_idx = *self.textnorm_dict.get("withitn").unwrap_or(&14);
        let prompt_ids = vec![lid_idx, 1i64, 2i64, itn_idx];

        let (t_run, feat_buf, mask_buf) = if self.active_dml && t_valid < self.fixed_len {
            let target = self.fixed_len;
            let mut full = vec![0.0f32; target * 560];
            full[..t_valid * 560].copy_from_slice(&lfr_feat[..t_valid * 560]);
            let last_row = &lfr_feat[(t_valid - 1) * 560..t_valid * 560];
            for r in t_valid..target {
                full[r * 560..(r + 1) * 560].copy_from_slice(last_row);
            }
            let mut mask = vec![0.0f32; target];
            for v in &mut mask[..t_valid] {
                *v = 1.0;
            }
            (target, full, mask)
        } else {
            (
                t_valid,
                lfr_feat[..t_valid * 560].to_vec(),
                vec![1.0f32; t_valid],
            )
        };

        let t_prompt = Tensor::from_array(([1usize, 4usize], prompt_ids))
            .map_err(|e| format!("构造 SenseVoice prompt_ids 失败: {e}"))?;

        let enc_out = if self.enc_is_f16 {
            let f_h: Vec<f16> = feat_buf.iter().map(|&v| f16::from_f32(v)).collect();
            let m_h: Vec<f16> = mask_buf.iter().map(|&v| f16::from_f32(v)).collect();
            let t_f = Tensor::from_array(([1usize, t_run, 560usize], f_h))
                .map_err(|e| format!("构造 speech_feat f16 失败: {e}"))?;
            let t_m = Tensor::from_array(([1usize, t_run], m_h))
                .map_err(|e| format!("构造 mask f16 失败: {e}"))?;
            self.sess_enc
                .run(ort::inputs![
                    "speech_feat" => t_f,
                    "mask" => t_m,
                    "prompt_ids" => t_prompt
                ])
                .map_err(|e| format!("SenseVoice Encoder 推理失败: {e}"))?
        } else {
            let t_f = Tensor::from_array(([1usize, t_run, 560usize], feat_buf))
                .map_err(|e| format!("构造 speech_feat f32 失败: {e}"))?;
            let t_m = Tensor::from_array(([1usize, t_run], mask_buf))
                .map_err(|e| format!("构造 mask f32 失败: {e}"))?;
            self.sess_enc
                .run(ort::inputs![
                    "speech_feat" => t_f,
                    "mask" => t_m,
                    "prompt_ids" => t_prompt
                ])
                .map_err(|e| format!("SenseVoice Encoder 推理失败: {e}"))?
        };

        // Extract encoder output `(1, t_run + 4, 512)` and feed CTC decoder
        let (enc_shape, enc_f32) = extract_f32_or_f16(&enc_out[0])?;
        let t_plus_4 = enc_shape.get(1).copied().unwrap_or(0) as usize;
        let enc_dim = enc_shape.get(2).copied().unwrap_or(512) as usize;

        let dec_out = if self.dec_is_f16 {
            let enc_h: Vec<f16> = enc_f32.iter().map(|&v| f16::from_f32(v)).collect();
            let t_enc = Tensor::from_array(([1usize, t_plus_4, enc_dim], enc_h))
                .map_err(|e| format!("构造 enc_out f16 失败: {e}"))?;
            self.sess_dec
                .run(ort::inputs!["enc_out" => t_enc])
                .map_err(|e| format!("SenseVoice CTC 推理失败: {e}"))?
        } else {
            let t_enc = Tensor::from_array(([1usize, t_plus_4, enc_dim], enc_f32))
                .map_err(|e| format!("构造 enc_out f32 失败: {e}"))?;
            self.sess_dec
                .run(ort::inputs!["enc_out" => t_enc])
                .map_err(|e| format!("SenseVoice CTC 推理失败: {e}"))?
        };

        // Output[1] is `topk_indices` of shape `(1, T+4, K)` (i64 or i32)
        let (idx_shape, topk_ids) = extract_indices(&dec_out[1])?;
        let k_dim = idx_shape.get(2).copied().unwrap_or(1) as usize;
        let total_frames = idx_shape.get(1).copied().unwrap_or(0) as usize;
        let start = 4usize.min(total_frames);
        let end = (t_valid + 4).min(total_frames);

        // Greedy CTC collapse skipping blank_id == 0
        let mut text = String::new();
        let mut prev_id = -1i64;
        for f in start..end {
            let tid = topk_ids[f * k_dim];
            if tid == prev_id {
                continue;
            }
            prev_id = tid;
            if tid <= 0 {
                continue;
            }
            if let Some(piece) = self.vocab.get(tid as usize) {
                if piece.starts_with("<|") && piece.ends_with("|>") {
                    continue;
                }
                text.push_str(&piece.replace('\u{2581}', " "));
            }
        }

        Ok(text.trim().to_string())
    }
}

impl AsrEngine for SenseVoiceEngine {
    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn transcribe(
        &mut self,
        audio_16k: &[f32],
        language: &str,
        _context: &str,
    ) -> Result<AsrResult, String> {
        let t0 = Instant::now();
        if audio_16k.len() < 1600 {
            return Ok(AsrResult {
                text: String::new(),
                latency_sec: t0.elapsed().as_secs_f32(),
            });
        }

        let (lfr, t_lfr) = self.mel.extract_lfr(audio_16k);
        let chunk_frames = (CHUNK_SEC * 100) / 6;
        let overlap_frames = (OVERLAP_SEC * 100) / 6;
        let stride = (chunk_frames - overlap_frames).max(1);

        let mut merged = String::new();
        let mut start = 0usize;
        while start < t_lfr {
            let end = (start + chunk_frames).min(t_lfr);
            let slice = &lfr[start * 560..end * 560];
            let piece = self.decode_lfr_chunk(slice, end - start, language)?;
            if merged.is_empty() {
                merged = piece;
            } else {
                merged = merge_overlap_text(&merged, &piece);
            }
            if end == t_lfr {
                break;
            }
            start += stride;
        }

        Ok(AsrResult {
            text: merged.trim().to_string(),
            latency_sec: t0.elapsed().as_secs_f32(),
        })
    }
}

fn read_sensevoice_metadata(sess: &Session) -> (HashMap<String, i64>, HashMap<String, i64>) {
    let mut lid: HashMap<String, i64> = HashMap::from([
        ("auto".into(), 0),
        ("zh".into(), 3),
        ("en".into(), 4),
        ("yue".into(), 7),
        ("ja".into(), 11),
        ("ko".into(), 12),
    ]);
    let mut tn: HashMap<String, i64> = HashMap::from([("withitn".into(), 14), ("woitn".into(), 15)]);

    if let Ok(meta) = sess.metadata() {
        if let Some(s) = meta.custom("lid_dict") {
            if let Ok(parsed) = serde_json::from_str::<HashMap<String, i64>>(&s) {
                lid = parsed;
            }
        }
        if let Some(s) = meta.custom("textnorm_dict") {
            if let Ok(parsed) = serde_json::from_str::<HashMap<String, i64>>(&s) {
                tn = parsed;
            }
        }
    }
    (lid, tn)
}

fn map_sv_lang(lang: &str) -> &str {
    match lang.trim().to_ascii_lowercase().as_str() {
        "zh" | "chinese" => "zh",
        "en" | "english" => "en",
        "ja" | "japanese" => "ja",
        "ko" | "korean" => "ko",
        "yue" | "cantonese" => "yue",
        _ => "auto",
    }
}

fn extract_f32_or_f16(val: &ort::value::DynValue) -> Result<(Vec<i64>, Vec<f32>), String> {
    if let Ok((shape, slice)) = val.try_extract_tensor::<f32>() {
        return Ok((shape.iter().copied().collect(), slice.to_vec()));
    }
    if let Ok((shape, slice)) = val.try_extract_tensor::<f16>() {
        return Ok((
            shape.iter().copied().collect(),
            slice.iter().map(|v| v.to_f32()).collect(),
        ));
    }
    Err("SenseVoice 张量输出类型不支持".into())
}

fn extract_indices(val: &ort::value::DynValue) -> Result<(Vec<i64>, Vec<i64>), String> {
    if let Ok((shape, slice)) = val.try_extract_tensor::<i64>() {
        return Ok((shape.iter().copied().collect(), slice.to_vec()));
    }
    if let Ok((shape, slice)) = val.try_extract_tensor::<i32>() {
        return Ok((
            shape.iter().copied().collect(),
            slice.iter().map(|&v| v as i64).collect(),
        ));
    }
    Err("SenseVoice CTC 索引输出类型不支持".into())
}

/// Minimal zero-dependency protobuf wire-format parser for SentencePiece `ModelProto`.
/// Extracts `repeated SentencePiece pieces = 1;` -> `optional string piece = 1;`.
pub fn parse_sentencepiece_vocab(path: &Path) -> Result<Vec<String>, String> {
    let data = fs::read(path)
        .map_err(|e| format!("无法读取 SentencePiece 词表 {}: {e}", path.display()))?;
    parse_sentencepiece_bytes(&data)
}

fn parse_sentencepiece_bytes(data: &[u8]) -> Result<Vec<String>, String> {
    let mut vocab = Vec::with_capacity(25_000);
    let mut pos = 0usize;
    while pos < data.len() {
        let (tag, next) = read_varint(data, pos)?;
        pos = next;
        let field_num = tag >> 3;
        let wire_type = tag & 7;
        match wire_type {
            0 => {
                let (_, n) = read_varint(data, pos)?;
                pos = n;
            }
            1 => pos += 8,
            2 => {
                let (len, n) = read_varint(data, pos)?;
                pos = n;
                let end = pos + len as usize;
                if end > data.len() {
                    return Err("SentencePiece protobuf 长度越界".into());
                }
                if field_num == 1 {
                    let piece = parse_sp_piece(&data[pos..end])?;
                    vocab.push(piece);
                }
                pos = end;
            }
            5 => pos += 4,
            _ => return Err(format!("未知 protobuf wire_type={wire_type}")),
        }
    }
    if vocab.is_empty() {
        return Err("SentencePiece 词表为空".into());
    }
    Ok(vocab)
}

fn parse_sp_piece(msg: &[u8]) -> Result<String, String> {
    let mut pos = 0usize;
    let mut piece = String::new();
    while pos < msg.len() {
        let (tag, next) = read_varint(msg, pos)?;
        pos = next;
        let field_num = tag >> 3;
        let wire_type = tag & 7;
        match wire_type {
            0 => {
                let (_, n) = read_varint(msg, pos)?;
                pos = n;
            }
            1 => pos += 8,
            2 => {
                let (len, n) = read_varint(msg, pos)?;
                pos = n;
                let end = pos + len as usize;
                if end > msg.len() {
                    return Err("SentencePiece piece 字段越界".into());
                }
                if field_num == 1 {
                    piece = String::from_utf8_lossy(&msg[pos..end]).to_string();
                }
                pos = end;
            }
            5 => pos += 4,
            _ => return Err(format!("未知 piece wire_type={wire_type}")),
        }
    }
    Ok(piece)
}

fn read_varint(buf: &[u8], mut pos: usize) -> Result<(u64, usize), String> {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        if pos >= buf.len() || shift >= 64 {
            return Err("protobuf varint 解析越界".into());
        }
        let b = buf[pos];
        pos += 1;
        result |= ((b & 0x7F) as u64) << shift;
        if (b & 0x80) == 0 {
            return Ok((result, pos));
        }
        shift += 7;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentencepiece_protobuf_parser_extracts_pieces() {
        // Construct minimal valid ModelProto with 2 SentencePiece entries: "<unk>", "你好"
        let mut msg = Vec::new();
        for s in ["<unk>", "你好"] {
            let b = s.as_bytes();
            let mut inner = vec![0x0A, b.len() as u8];
            inner.extend_from_slice(b);
            // add float score field 2 (wire_type 5 -> tag 0x15)
            inner.push(0x15);
            inner.extend_from_slice(&0.0f32.to_le_bytes());
            msg.push(0x0A);
            msg.push(inner.len() as u8);
            msg.extend_from_slice(&inner);
        }
        let vocab = parse_sentencepiece_bytes(&msg).unwrap();
        assert_eq!(vocab, vec!["<unk>", "你好"]);
    }
}
