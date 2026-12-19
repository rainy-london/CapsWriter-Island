//! Fast zero-copy GGUF `token_embd.weight` extractor & GGML block dequantizer
//! (supports F32, F16, Q8_0, Q4_K, Q5_K, Q6_K). Cross-platform pure Rust.

use half::f16;
use memmap2::Mmap;
use std::fs::File;
use std::path::Path;

const GGML_TYPE_F32: u32 = 0;
const GGML_TYPE_F16: u32 = 1;
const GGML_TYPE_Q8_0: u32 = 8;
const GGML_TYPE_Q4_K: u32 = 12;
const GGML_TYPE_Q5_K: u32 = 13;
const GGML_TYPE_Q6_K: u32 = 14;

pub struct GgufEmbeddingTable {
    mmap: Mmap,
    data_start: usize,
    n_embd: usize,
    vocab_size: usize,
    qtype: u32,
    bytes_per_row: usize,
}

impl GgufEmbeddingTable {
    pub fn open(gguf_path: &Path) -> Result<Self, String> {
        Self::open_tensor(gguf_path, "token_embd.weight")
    }

    pub fn open_tensor(gguf_path: &Path, tensor_name: &str) -> Result<Self, String> {
        let file = File::open(gguf_path)
            .map_err(|e| format!("无法打开 GGUF 文件 {}: {e}", gguf_path.display()))?;
        let mmap = unsafe {
            Mmap::map(&file)
                .map_err(|e| format!("无法映射 GGUF 文件 {}: {e}", gguf_path.display()))?
        };
        let buf = &mmap[..];
        if buf.len() < 24 || &buf[0..4] != b"GGUF" {
            return Err("无效的 GGUF 文件头".into());
        }

        let tensor_count = read_u64(buf, 8)? as usize;
        let kv_count = read_u64(buf, 16)? as usize;
        let mut offs = 24usize;
        let mut alignment = 32usize;

        for _ in 0..kv_count {
            let key_len = read_u64(buf, offs)? as usize;
            offs += 8;
            let key = buf
                .get(offs..offs + key_len)
                .ok_or_else(|| "GGUF KV key 越界".to_string())?;
            offs += key_len;
            let vtype = read_u32(buf, offs)?;
            offs += 4;
            if key == b"general.alignment" && vtype == 4 {
                alignment = (read_u32(buf, offs)? as usize).max(1);
                offs += 4;
            } else {
                offs = skip_gguf_value(buf, offs, vtype)?;
            }
        }

        let target_bytes = tensor_name.as_bytes();
        let mut found: Option<(usize, usize, u32, usize)> = None;

        for _ in 0..tensor_count {
            let name_len = read_u64(buf, offs)? as usize;
            offs += 8;
            let name = buf
                .get(offs..offs + name_len)
                .ok_or_else(|| "GGUF tensor name 越界".to_string())?;
            offs += name_len;
            let n_dims = read_u32(buf, offs)? as usize;
            offs += 4;
            let mut dims = [0u64; 4];
            for d in 0..n_dims {
                let v = read_u64(buf, offs)?;
                if d < 4 {
                    dims[d] = v;
                }
                offs += 8;
            }
            let t_type = read_u32(buf, offs)?;
            offs += 4;
            let rel_offset = read_u64(buf, offs)? as usize;
            offs += 8;

            if name == target_bytes && n_dims >= 2 {
                found = Some((dims[0] as usize, dims[1] as usize, t_type, rel_offset));
            }
        }

        let rem = offs % alignment;
        if rem != 0 {
            offs += alignment - rem;
        }
        let data_offset = offs;

        let (n_embd, vocab_size, qtype, rel_offset) =
            found.ok_or_else(|| format!("GGUF 中未找到张量 {tensor_name}"))?;

        let bytes_per_row = match qtype {
            GGML_TYPE_F32 => n_embd * 4,
            GGML_TYPE_F16 => n_embd * 2,
            GGML_TYPE_Q8_0 => (n_embd / 32) * 34,
            GGML_TYPE_Q4_K => (n_embd / 256) * 144,
            GGML_TYPE_Q5_K => (n_embd / 256) * 176,
            GGML_TYPE_Q6_K => (n_embd / 256) * 210,
            other => return Err(format!("不支持的 GGUF Embedding 量化格式 ID={other}")),
        };

        let data_start = data_offset
            .checked_add(rel_offset)
            .ok_or_else(|| "GGUF offset 溢出".to_string())?;
        let total_bytes = vocab_size
            .checked_mul(bytes_per_row)
            .ok_or_else(|| "GGUF tensor size 溢出".to_string())?;
        if data_start + total_bytes > buf.len() {
            return Err("GGUF Embedding 张量数据超出文件长度".into());
        }

        Ok(Self {
            mmap,
            data_start,
            n_embd,
            vocab_size,
            qtype,
            bytes_per_row,
        })
    }

    #[allow(dead_code)]
    pub fn n_embd(&self) -> usize {
        self.n_embd
    }

    #[allow(dead_code)]
    pub fn vocab_size(&self) -> usize {
        self.vocab_size
    }

    #[allow(dead_code)]
    pub fn qtype(&self) -> u32 {
        self.qtype
    }

    /// Look up and dequantize one token's embedding row into `dst` (len == `self.n_embd`).
    pub fn write_token_embd(&self, token_id: i32, dst: &mut [f32]) {
        debug_assert_eq!(dst.len(), self.n_embd);
        if token_id < 0 || (token_id as usize) >= self.vocab_size {
            dst.fill(0.0);
            return;
        }
        let start = self.data_start + (token_id as usize) * self.bytes_per_row;
        let row = &self.mmap[start..start + self.bytes_per_row];

        match self.qtype {
            GGML_TYPE_F32 => {
                for (i, chunk) in row.chunks_exact(4).enumerate() {
                    dst[i] = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                }
            }
            GGML_TYPE_F16 => {
                for (i, chunk) in row.chunks_exact(2).enumerate() {
                    dst[i] = f16::from_le_bytes([chunk[0], chunk[1]]).to_f32();
                }
            }
            GGML_TYPE_Q8_0 => dequantize_row_q8_0(row, dst),
            GGML_TYPE_Q4_K => dequantize_row_q4_k(row, dst),
            GGML_TYPE_Q5_K => dequantize_row_q5_k(row, dst),
            GGML_TYPE_Q6_K => dequantize_row_q6_k(row, dst),
            _ => dst.fill(0.0),
        }
    }

    pub fn lookup_tokens(&self, tokens: &[i32]) -> Vec<f32> {
        let mut out = vec![0.0f32; tokens.len() * self.n_embd];
        for (i, &tid) in tokens.iter().enumerate() {
            self.write_token_embd(tid, &mut out[i * self.n_embd..(i + 1) * self.n_embd]);
        }
        out
    }
}

fn read_u32(buf: &[u8], offs: usize) -> Result<u32, String> {
    let s = buf
        .get(offs..offs + 4)
        .ok_or_else(|| "GGUF 读取 u32 越界".to_string())?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u64(buf: &[u8], offs: usize) -> Result<u64, String> {
    let s = buf
        .get(offs..offs + 8)
        .ok_or_else(|| "GGUF 读取 u64 越界".to_string())?;
    Ok(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn scalar_size(vtype: u32) -> Option<usize> {
    match vtype {
        0 | 1 | 7 => Some(1),  // UINT8, INT8, BOOL
        2 | 3 => Some(2),      // UINT16, INT16
        4 | 5 | 6 => Some(4),  // UINT32, INT32, FLOAT32
        10 | 11 | 12 => Some(8), // UINT64, INT64, FLOAT64
        _ => None,
    }
}

fn skip_gguf_value(buf: &[u8], mut offs: usize, vtype: u32) -> Result<usize, String> {
    if let Some(sz) = scalar_size(vtype) {
        return Ok(offs + sz);
    }
    match vtype {
        8 => {
            let slen = read_u64(buf, offs)? as usize;
            Ok(offs + 8 + slen)
        }
        9 => {
            let itype = read_u32(buf, offs)?;
            let alen = read_u64(buf, offs + 4)? as usize;
            offs += 12;
            if let Some(sz) = scalar_size(itype) {
                Ok(offs + sz * alen)
            } else {
                for _ in 0..alen {
                    offs = skip_gguf_value(buf, offs, itype)?;
                }
                Ok(offs)
            }
        }
        _ => Err(format!("未知的 GGUF KV 类型 {vtype}")),
    }
}

fn dequantize_row_q8_0(src: &[u8], dst: &mut [f32]) {
    for (block_idx, block) in src.chunks_exact(34).enumerate() {
        let d = f16::from_le_bytes([block[0], block[1]]).to_f32();
        let out = &mut dst[block_idx * 32..(block_idx + 1) * 32];
        for i in 0..32 {
            out[i] = (block[2 + i] as i8) as f32 * d;
        }
    }
}

#[inline]
fn get_scale_min_k4(j: usize, q: &[u8]) -> (u8, u8) {
    if j < 4 {
        (q[j] & 63, q[j + 4] & 63)
    } else {
        (
            (q[j + 4] & 0x0F) | ((q[j - 4] >> 6) << 4),
            (q[j + 4] >> 4) | ((q[j] >> 6) << 4),
        )
    }
}

fn dequantize_row_q4_k(src: &[u8], dst: &mut [f32]) {
    for (b_idx, block) in src.chunks_exact(144).enumerate() {
        let d = f16::from_le_bytes([block[0], block[1]]).to_f32();
        let dmin = f16::from_le_bytes([block[2], block[3]]).to_f32();
        let scales = &block[4..16];
        let qs = &block[16..144];
        let out = &mut dst[b_idx * 256..(b_idx + 1) * 256];

        let mut out_pos = 0usize;
        for chunk in 0..4 {
            let is = chunk * 2;
            let (sc1, m1) = get_scale_min_k4(is, scales);
            let (sc2, m2) = get_scale_min_k4(is + 1, scales);
            let d1 = d * sc1 as f32;
            let min1 = dmin * m1 as f32;
            let d2 = d * sc2 as f32;
            let min2 = dmin * m2 as f32;
            let q = &qs[chunk * 32..(chunk + 1) * 32];
            for l in 0..32 {
                out[out_pos + l] = d1 * (q[l] & 0x0F) as f32 - min1;
            }
            for l in 0..32 {
                out[out_pos + 32 + l] = d2 * (q[l] >> 4) as f32 - min2;
            }
            out_pos += 64;
        }
    }
}

fn dequantize_row_q5_k(src: &[u8], dst: &mut [f32]) {
    for (b_idx, block) in src.chunks_exact(176).enumerate() {
        let d = f16::from_le_bytes([block[0], block[1]]).to_f32();
        let dmin = f16::from_le_bytes([block[2], block[3]]).to_f32();
        let scales = &block[4..16];
        let qh = &block[16..48];
        let qs = &block[48..176];
        let out = &mut dst[b_idx * 256..(b_idx + 1) * 256];

        let mut out_pos = 0usize;
        for chunk in 0..4 {
            let is = chunk * 2;
            let (sc1, m1) = get_scale_min_k4(is, scales);
            let (sc2, m2) = get_scale_min_k4(is + 1, scales);
            let d1 = d * sc1 as f32;
            let min1 = dmin * m1 as f32;
            let d2 = d * sc2 as f32;
            let min2 = dmin * m2 as f32;
            let u1 = 1u8 << (2 * chunk);
            let u2 = 1u8 << (2 * chunk + 1);
            let ql = &qs[chunk * 32..(chunk + 1) * 32];
            for l in 0..32 {
                let hi = if (qh[l] & u1) != 0 { 16u8 } else { 0u8 };
                out[out_pos + l] = d1 * ((ql[l] & 0x0F) + hi) as f32 - min1;
            }
            for l in 0..32 {
                let hi = if (qh[l] & u2) != 0 { 16u8 } else { 0u8 };
                out[out_pos + 32 + l] = d2 * ((ql[l] >> 4) + hi) as f32 - min2;
            }
            out_pos += 64;
        }
    }
}

fn dequantize_row_q6_k(src: &[u8], dst: &mut [f32]) {
    for (b_idx, block) in src.chunks_exact(210).enumerate() {
        let ql = &block[0..128];
        let qh = &block[128..192];
        let sc = &block[192..208];
        let d = f16::from_le_bytes([block[208], block[209]]).to_f32();
        let out = &mut dst[b_idx * 256..(b_idx + 1) * 256];

        for half in 0..2 {
            let ql_h = &ql[half * 64..(half + 1) * 64];
            let qh_h = &qh[half * 32..(half + 1) * 32];
            let sc_h = &sc[half * 8..(half + 1) * 8];
            let y = &mut out[half * 128..(half + 1) * 128];
            for l in 0..32 {
                let is = l / 16;
                let q1 = ((ql_h[l] & 0x0F) | (((qh_h[l] >> 0) & 3) << 4)) as i8 - 32;
                let q2 = ((ql_h[l + 32] & 0x0F) | (((qh_h[l] >> 2) & 3) << 4)) as i8 - 32;
                let q3 = ((ql_h[l] >> 4) | (((qh_h[l] >> 4) & 3) << 4)) as i8 - 32;
                let q4 = ((ql_h[l + 32] >> 4) | (((qh_h[l] >> 6) & 3) << 4)) as i8 - 32;
                y[l] = d * (sc_h[is] as i8) as f32 * q1 as f32;
                y[l + 32] = d * (sc_h[is + 2] as i8) as f32 * q2 as f32;
                y[l + 64] = d * (sc_h[is + 4] as i8) as f32 * q3 as f32;
                y[l + 96] = d * (sc_h[is + 6] as i8) as f32 * q4 as f32;
            }
        }
    }
}
