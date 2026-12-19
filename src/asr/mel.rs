//! Pure-Rust audio Mel-spectrogram feature extractors for Qwen3-ASR (128-bin Slaney Whisper Mel)
//! and SenseVoice-Small (80-bin HTK Mel + 7-frame LFR stacking).

use realfft::{RealFftPlanner, RealToComplex};
use std::f32::consts::PI;
use std::sync::Arc;

/// Exact Qwen3-ASR audio encoder output frame count after Conv2D subsampling.
pub fn qwen3_feat_output_len(input_frames: usize) -> usize {
    let rem = input_frames % 100;
    let tail = if rem == 0 {
        0
    } else {
        let feat = (rem - 1) / 2 + 1;
        let step2 = (feat - 1) / 2 + 1;
        (step2 - 1) / 2 + 1
    };
    tail + (input_frames / 100) * 13
}

/// 128-bin Whisper / Qwen3 Slaney Mel-spectrogram extractor.
pub struct WhisperMel {
    n_fft: usize,
    hop_length: usize,
    n_mels: usize,
    n_freqs: usize,
    /// Row-major `(n_mels, n_freqs)` Slaney-normalized triangular Mel filterbank
    filters: Vec<f32>,
    window: Vec<f32>,
    rfft: Arc<dyn RealToComplex<f32>>,
}

impl WhisperMel {
    pub fn new() -> Self {
        let sr = 16_000usize;
        let n_fft = 400usize;
        let hop_length = 160usize;
        let n_mels = 128usize;
        let n_freqs = n_fft / 2 + 1;

        let filters = build_slaney_mel_filters(sr, n_fft, n_mels, 0.0, 8000.0);
        let window: Vec<f32> = (0..n_fft)
            .map(|k| 0.5 - 0.5 * (2.0 * PI * k as f32 / n_fft as f32).cos())
            .collect();
        let mut planner = RealFftPlanner::<f32>::new();
        let rfft = planner.plan_fft_forward(n_fft);

        Self {
            n_fft,
            hop_length,
            n_mels,
            n_freqs,
            filters,
            window,
            rfft,
        }
    }

    /// Extract log-Mel spectrogram. Returns `(data, n_mels, n_frames)` in row-major `[mel * n_frames + t]`.
    pub fn extract(&self, audio: &[f32]) -> (Vec<f32>, usize, usize) {
        let n_frames_out = audio.len() / self.hop_length;
        if audio.is_empty() || n_frames_out == 0 {
            return (Vec::new(), self.n_mels, 0);
        }

        let pad_len = self.n_fft / 2;
        let padded = reflect_pad(audio, pad_len);
        let total_frames = 1 + (padded.len() - self.n_fft) / self.hop_length;
        let frames_to_compute = total_frames.min(n_frames_out);

        let mut in_buf = self.rfft.make_input_vec();
        let mut spec_buf = self.rfft.make_output_vec();
        let mut scratch = self.rfft.make_scratch_vec();
        let mut mag = vec![0.0f32; self.n_freqs];

        // Compute log10(mel_spec) in row-major `(n_mels, frames_to_compute)`
        let mut out = vec![0.0f32; self.n_mels * frames_to_compute];
        let mut global_max = f32::NEG_INFINITY;

        for t in 0..frames_to_compute {
            let off = t * self.hop_length;
            for i in 0..self.n_fft {
                in_buf[i] = padded[off + i] * self.window[i];
            }
            let _ = self.rfft.process_with_scratch(&mut in_buf, &mut spec_buf, &mut scratch);

            for k in 0..self.n_freqs {
                let c = spec_buf[k];
                mag[k] = c.re * c.re + c.im * c.im;
            }

            for m in 0..self.n_mels {
                let f_row = &self.filters[m * self.n_freqs..(m + 1) * self.n_freqs];
                let mut sum = 0.0f32;
                for k in 0..self.n_freqs {
                    sum += f_row[k] * mag[k];
                }
                let val = sum.max(1e-10).log10();
                if val > global_max {
                    global_max = val;
                }
                out[m * frames_to_compute + t] = val;
            }
        }

        // Normalize: clamp to (max - 8.0), then (x + 4.0) / 4.0
        let floor_val = global_max - 8.0;
        for v in &mut out {
            *v = (v.max(floor_val) + 4.0) * 0.25;
        }

        (out, self.n_mels, frames_to_compute)
    }
}

/// 80-bin HTK Mel + 7-frame LFR (560-dim) feature extractor for SenseVoice-Small.
pub struct SenseVoiceMel {
    n_fft: usize,
    hop_length: usize,
    n_mels: usize,
    n_freqs: usize,
    /// Row-major `(n_mels, n_freqs)` HTK Mel filterbank
    filters: Vec<f32>,
    window: Vec<f32>,
    rfft: Arc<dyn RealToComplex<f32>>,
}

impl SenseVoiceMel {
    pub fn new() -> Self {
        let sr = 16_000usize;
        let n_fft = 400usize;
        let hop_length = 160usize;
        let n_mels = 80usize;
        let n_freqs = n_fft / 2 + 1;

        let filters = build_htk_mel_filters(sr, n_fft, n_mels, 20.0, 8000.0);
        let window: Vec<f32> = (0..n_fft)
            .map(|k| 0.54 - 0.46 * (2.0 * PI * k as f32 / n_fft as f32).cos())
            .collect();
        let mut planner = RealFftPlanner::<f32>::new();
        let rfft = planner.plan_fft_forward(n_fft);

        Self {
            n_fft,
            hop_length,
            n_mels,
            n_freqs,
            filters,
            window,
            rfft,
        }
    }

    /// Extract LFR-stacked features. Returns `(data, t_lfr, 560)` in row-major `[t * 560 + d]`.
    pub fn extract_lfr(&self, audio: &[f32]) -> (Vec<f32>, usize) {
        if audio.is_empty() {
            return (Vec::new(), 0);
        }

        // 1. DC mean removal + pre-emphasis (0.97)
        let mean: f32 = audio.iter().sum::<f32>() / audio.len() as f32;
        let mut pe = vec![0.0f32; audio.len()];
        let mut prev = audio[0] - mean;
        pe[0] = prev;
        for i in 1..audio.len() {
            let cur = audio[i] - mean;
            pe[i] = cur - 0.97 * prev;
            prev = cur;
        }

        // 2. Zero-padded STFT
        let half = self.n_fft / 2;
        let mut padded = vec![0.0f32; pe.len() + 2 * half];
        padded[half..half + pe.len()].copy_from_slice(&pe);

        let t_mel = 1 + (padded.len() - self.n_fft) / self.hop_length;
        let mut in_buf = self.rfft.make_input_vec();
        let mut spec_buf = self.rfft.make_output_vec();
        let mut scratch = self.rfft.make_scratch_vec();
        let mut mag = vec![0.0f32; self.n_freqs];
        let mut log_mel = vec![0.0f32; t_mel * self.n_mels];

        for t in 0..t_mel {
            let off = t * self.hop_length;
            for i in 0..self.n_fft {
                in_buf[i] = padded[off + i] * self.window[i];
            }
            let _ = self.rfft.process_with_scratch(&mut in_buf, &mut spec_buf, &mut scratch);
            for k in 0..self.n_freqs {
                let c = spec_buf[k];
                mag[k] = c.re * c.re + c.im * c.im;
            }
            let row = &mut log_mel[t * self.n_mels..(t + 1) * self.n_mels];
            for m in 0..self.n_mels {
                let f_row = &self.filters[m * self.n_freqs..(m + 1) * self.n_freqs];
                let mut sum = 0.0f32;
                for k in 0..self.n_freqs {
                    sum += f_row[k] * mag[k];
                }
                row[m] = (sum + 1e-7).ln();
            }
        }

        // 3. LFR stack (7 frames concatenated, stride 6 -> 560 dims)
        let t_lfr = (t_mel + 5) / 6;
        let mut lfr = vec![0.0f32; t_lfr * 560];

        let get_frame = |idx: isize| -> &[f32] {
            let clamped = idx.clamp(0, (t_mel - 1) as isize) as usize;
            &log_mel[clamped * self.n_mels..(clamped + 1) * self.n_mels]
        };

        for t in 0..t_lfr {
            let dst = &mut lfr[t * 560..(t + 1) * 560];
            for k in 0..7 {
                // Left pad of 3 frames corresponds to offset (t * 6 + k - 3)
                let src_idx = (t * 6 + k) as isize - 3;
                dst[k * 80..(k + 1) * 80].copy_from_slice(get_frame(src_idx));
            }
        }

        (lfr, t_lfr)
    }
}

fn reflect_pad(src: &[f32], pad: usize) -> Vec<f32> {
    let n = src.len();
    let mut out = Vec::with_capacity(n + 2 * pad);
    if n <= 1 {
        let v = src.first().copied().unwrap_or(0.0);
        out.resize(n + 2 * pad, v);
        return out;
    }
    let period = 2 * (n - 1);
    let reflect_idx = |i: isize| -> usize {
        let mut m = i.rem_euclid(period as isize) as usize;
        if m >= n {
            m = period - m;
        }
        m
    };
    for i in (1..=pad).rev() {
        out.push(src[reflect_idx(-(i as isize))]);
    }
    out.extend_from_slice(src);
    for i in 1..=pad {
        out.push(src[reflect_idx((n - 1 + i) as isize)]);
    }
    out
}

fn hz_to_mel_slaney(freq: f64) -> f64 {
    let f_sp = 200.0 / 3.0;
    let min_log_hz = 1000.0;
    let min_log_mel = min_log_hz / f_sp;
    let logstep = 6.4f64.ln() / 27.0;
    if freq >= min_log_hz {
        min_log_mel + (freq / min_log_hz).ln() / logstep
    } else {
        freq / f_sp
    }
}

fn mel_to_hz_slaney(mel: f64) -> f64 {
    let f_sp = 200.0 / 3.0;
    let min_log_hz = 1000.0;
    let min_log_mel = min_log_hz / f_sp;
    let logstep = 6.4f64.ln() / 27.0;
    if mel >= min_log_mel {
        min_log_hz * (logstep * (mel - min_log_mel)).exp()
    } else {
        mel * f_sp
    }
}

fn build_slaney_mel_filters(
    sr: usize,
    n_fft: usize,
    n_mels: usize,
    f_min: f64,
    f_max: f64,
) -> Vec<f32> {
    let n_freqs = n_fft / 2 + 1;
    let m_min = hz_to_mel_slaney(f_min);
    let m_max = hz_to_mel_slaney(f_max);
    let f_pts: Vec<f64> = (0..n_mels + 2)
        .map(|i| {
            let m = m_min + (m_max - m_min) * (i as f64) / ((n_mels + 1) as f64);
            mel_to_hz_slaney(m)
        })
        .collect();

    let mut fb = vec![0.0f32; n_mels * n_freqs];
    let nyquist = (sr / 2) as f64;
    for m in 0..n_mels {
        let f_left = f_pts[m];
        let f_center = f_pts[m + 1];
        let f_right = f_pts[m + 2];
        let enorm = 2.0 / (f_right - f_left);
        for k in 0..n_freqs {
            let freq = nyquist * (k as f64) / ((n_freqs - 1) as f64);
            let down = (freq - f_left) / (f_center - f_left);
            let up = (f_right - freq) / (f_right - f_center);
            let val = down.min(up).max(0.0) * enorm;
            fb[m * n_freqs + k] = val as f32;
        }
    }
    fb
}

fn build_htk_mel_filters(
    sr: usize,
    n_fft: usize,
    n_mels: usize,
    f_min: f64,
    f_max: f64,
) -> Vec<f32> {
    let n_freqs = n_fft / 2 + 1;
    let hz_to_mel = |f: f64| 2595.0 * (1.0 + f / 700.0).log10();
    let mel_to_hz = |m: f64| 700.0 * (10.0f64.powf(m / 2595.0) - 1.0);
    let m_min = hz_to_mel(f_min);
    let m_max = hz_to_mel(f_max);
    let f_pts: Vec<f64> = (0..n_mels + 2)
        .map(|i| {
            let m = m_min + (m_max - m_min) * (i as f64) / ((n_mels + 1) as f64);
            mel_to_hz(m)
        })
        .collect();

    let mut fb = vec![0.0f32; n_mels * n_freqs];
    let nyquist = (sr / 2) as f64;
    for m in 0..n_mels {
        let f_left = f_pts[m];
        let f_center = f_pts[m + 1];
        let f_right = f_pts[m + 2];
        for k in 0..n_freqs {
            let freq = nyquist * (k as f64) / ((n_freqs - 1) as f64);
            let down = (freq - f_left) / (f_center - f_left);
            let up = (f_right - freq) / (f_right - f_center);
            fb[m * n_freqs + k] = down.min(up).max(0.0) as f32;
        }
    }
    fb
}

/// Kaldi-compatible 80-bin HTK Fbank + 7-frame LFR (560-dim) feature extractor for Paraformer.
/// Matches `kaldi-native-fbank` (`n_fft=512`, `win_len=400`, `hop=160`, Hamming window,
/// PCM16 32768 scaling, per-frame DC removal & 0.97 pre-emphasis, `snip_edges=true`).
pub struct ParaformerFbank {
    win_len: usize,
    hop_length: usize,
    n_fft: usize,
    n_mels: usize,
    n_freqs: usize,
    filters: Vec<f32>,
    window: Vec<f32>,
    rfft: Arc<dyn RealToComplex<f32>>,
}

impl ParaformerFbank {
    pub fn new() -> Self {
        let sr = 16_000usize;
        let win_len = 400usize;
        let hop_length = 160usize;
        let n_fft = 512usize;
        let n_mels = 80usize;
        let n_freqs = n_fft / 2 + 1;

        let filters = build_kaldi_mel_filters(sr, n_fft, n_mels, 20.0, 8000.0);
        let window: Vec<f32> = (0..win_len)
            .map(|k| 0.54 - 0.46 * (2.0 * PI * k as f32 / (win_len - 1) as f32).cos())
            .collect();
        let mut planner = RealFftPlanner::<f32>::new();
        let rfft = planner.plan_fft_forward(n_fft);

        Self {
            win_len,
            hop_length,
            n_fft,
            n_mels,
            n_freqs,
            filters,
            window,
            rfft,
        }
    }

    /// Extract LFR-stacked 560-dim features from normalized `[-1.0, 1.0]` 16 kHz audio,
    /// applying `(lfr + neg_mean) * inv_stddev` CMVN normalization.
    pub fn extract_lfr_cmvn(
        &self,
        audio_norm: &[f32],
        neg_mean: &[f32],
        inv_stddev: &[f32],
    ) -> (Vec<f32>, usize) {
        if audio_norm.len() < self.win_len {
            return (Vec::new(), 0);
        }

        let n_frames = 1 + (audio_norm.len() - self.win_len) / self.hop_length;
        let mut in_buf = self.rfft.make_input_vec();
        let mut spec_buf = self.rfft.make_output_vec();
        let mut scratch = self.rfft.make_scratch_vec();
        let mut frame = vec![0.0f32; self.win_len];
        let mut mag = vec![0.0f32; self.n_freqs];
        let mut fbank = vec![0.0f32; n_frames * self.n_mels];

        for t in 0..n_frames {
            let off = t * self.hop_length;
            let mut sum = 0.0f32;
            for i in 0..self.win_len {
                let s = audio_norm[off + i] * 32768.0;
                frame[i] = s;
                sum += s;
            }
            let mean = sum / self.win_len as f32;
            for v in &mut frame {
                *v -= mean;
            }

            // Kaldi per-frame pre-emphasis (0.97) + Hamming window + zero-pad to 512
            in_buf[0] = frame[0] * (1.0 - 0.97) * self.window[0];
            for i in 1..self.win_len {
                in_buf[i] = (frame[i] - 0.97 * frame[i - 1]) * self.window[i];
            }
            for i in self.win_len..self.n_fft {
                in_buf[i] = 0.0;
            }

            let _ = self
                .rfft
                .process_with_scratch(&mut in_buf, &mut spec_buf, &mut scratch);
            for k in 0..self.n_freqs {
                let c = spec_buf[k];
                mag[k] = c.re * c.re + c.im * c.im;
            }

            let row = &mut fbank[t * self.n_mels..(t + 1) * self.n_mels];
            for m in 0..self.n_mels {
                let f_row = &self.filters[m * self.n_freqs..(m + 1) * self.n_freqs];
                let mut e = 0.0f32;
                for k in 0..self.n_freqs {
                    e += f_row[k] * mag[k];
                }
                row[m] = e.max(1.1920929e-7).ln();
            }
        }

        // FunASR LFR (m=7, n=6): left pad 3 frames with fbank[0], ceil(n_frames / 6) output frames
        let lfr_m = 7usize;
        let lfr_n = 6usize;
        let t_lfr = (n_frames + lfr_n - 1) / lfr_n;
        let mut lfr = vec![0.0f32; t_lfr * 560];

        let get_frame = |idx: isize| -> &[f32] {
            let clamped = idx.clamp(0, (n_frames - 1) as isize) as usize;
            &fbank[clamped * self.n_mels..(clamped + 1) * self.n_mels]
        };

        for t in 0..t_lfr {
            let dst = &mut lfr[t * 560..(t + 1) * 560];
            for k in 0..lfr_m {
                let src_idx = (t * lfr_n + k) as isize - 3;
                dst[k * 80..(k + 1) * 80].copy_from_slice(get_frame(src_idx));
            }
            if neg_mean.len() == 560 && inv_stddev.len() == 560 {
                for d in 0..560 {
                    dst[d] = (dst[d] + neg_mean[d]) * inv_stddev[d];
                }
            }
        }

        (lfr, t_lfr)
    }
}

fn build_kaldi_mel_filters(
    sr: usize,
    n_fft: usize,
    n_mels: usize,
    f_min: f64,
    f_max: f64,
) -> Vec<f32> {
    let n_freqs = n_fft / 2 + 1;
    let mel = |f: f64| 1127.0 * (1.0 + f / 700.0).ln();
    let m_lo = mel(f_min);
    let m_hi = mel(f_max);
    let m_pts: Vec<f64> = (0..n_mels + 2)
        .map(|i| m_lo + (m_hi - m_lo) * (i as f64) / ((n_mels + 1) as f64))
        .collect();

    let fft_bin_width = sr as f64 / n_fft as f64;
    let mut fb = vec![0.0f32; n_mels * n_freqs];
    for b in 0..n_mels {
        let left_mel = m_pts[b];
        let center_mel = m_pts[b + 1];
        let right_mel = m_pts[b + 2];
        for k in 0..n_freqs {
            let f_mel = mel(k as f64 * fft_bin_width);
            let up = (f_mel - left_mel) / (center_mel - left_mel);
            let down = (right_mel - f_mel) / (right_mel - center_mel);
            let w = up.min(down);
            if w > 0.0 {
                fb[b * n_freqs + k] = w as f32;
            }
        }
    }
    fb
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whisper_and_sensevoice_mel_shapes_are_exact() {
        let audio: Vec<f32> = (0..16_000)
            .map(|i| 0.25 * (2.0 * PI * 440.0 * i as f32 / 16_000.0).sin())
            .collect();

        let wmel = WhisperMel::new();
        let (wdata, n_mels, n_frames) = wmel.extract(&audio);
        assert_eq!(n_mels, 128);
        assert_eq!(n_frames, 100);
        assert_eq!(wdata.len(), 128 * 100);
        assert_eq!(qwen3_feat_output_len(100), 13);
        assert_eq!(qwen3_feat_output_len(250), 26 + 7);

        let smel = SenseVoiceMel::new();
        let (sdata, t_lfr) = smel.extract_lfr(&audio);
        assert_eq!(t_lfr, 17);
        assert_eq!(sdata.len(), 17 * 560);

        let pf = ParaformerFbank::new();
        let (pdata, pt_lfr) = pf.extract_lfr_cmvn(&audio, &[], &[]);
        assert_eq!(pt_lfr, 17);
        assert_eq!(pdata.len(), 17 * 560);
    }
}
