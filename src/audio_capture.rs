//! Unified WASAPI shared-mode audio capture: simultaneous 16 kHz mono recording
//! (with Kaiser-windowed sinc polyphase resampling) + 9-bar live RMS waveform meter.
//! Microphone is ONLY opened during active recording and released immediately on stop.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::GUID;
use windows::Win32::Media::Audio::{
    eCapture, eConsole, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};

const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

pub const BAR_COUNT: usize = 9;
pub const TARGET_SAMPLE_RATE: u32 = 16_000;

struct CaptureShared {
    live_available: bool,
    raw_level: f32,
    peak_history: [f32; BAR_COUNT],
    samples: Vec<f32>,
    source_sr: u32,
    error: Option<String>,
}

pub struct AudioCapturer {
    meter_enabled: bool,
    active: Arc<AtomicBool>,
    shared: Arc<Mutex<CaptureShared>>,
    worker: Option<JoinHandle<()>>,
    bars: [f32; BAR_COUNT],
    start_ts: Instant,
}

impl AudioCapturer {
    pub fn new(meter_enabled: bool) -> Self {
        Self {
            meter_enabled,
            active: Arc::new(AtomicBool::new(false)),
            shared: Arc::new(Mutex::new(CaptureShared {
                live_available: false,
                raw_level: 0.0,
                peak_history: [0.0; BAR_COUNT],
                samples: Vec::new(),
                source_sr: TARGET_SAMPLE_RATE,
                error: None,
            })),
            worker: None,
            bars: [0.14; BAR_COUNT],
            start_ts: Instant::now(),
        }
    }

    pub fn set_meter_enabled(&mut self, enabled: bool) {
        self.meter_enabled = enabled;
    }

    /// Start capturing audio. When `record_audio` is `false` (companion mode meter only),
    /// samples are not buffered in memory and capture only starts if `meter_enabled` is true.
    pub fn start(&mut self, record_audio: bool) {
        self.stop_discard();
        self.start_ts = Instant::now();
        {
            let mut s = self.shared.lock().unwrap();
            s.live_available = false;
            s.raw_level = 0.0;
            s.peak_history = [0.0; BAR_COUNT];
            s.samples.clear();
            s.source_sr = TARGET_SAMPLE_RATE;
            s.error = None;
        }

        if !record_audio && !self.meter_enabled {
            return;
        }

        let active = Arc::new(AtomicBool::new(true));
        self.active = Arc::clone(&active);
        let shared = Arc::clone(&self.shared);

        self.worker = thread::Builder::new()
            .name("wasapi-capture".into())
            .spawn(move || {
                capture_loop(active, shared, record_audio);
            })
            .ok();
    }

    /// Stop capturing and discard buffered samples.
    pub fn stop_discard(&mut self) {
        self.active.store(false, Ordering::SeqCst);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        if let Ok(mut s) = self.shared.lock() {
            s.live_available = false;
            s.raw_level = 0.0;
            s.samples.clear();
        }
    }

    /// Stop capturing, join the capture thread, and return 16 kHz mono f32 audio samples.
    pub fn stop_and_take_16k(&mut self) -> Result<Vec<f32>, String> {
        self.active.store(false, Ordering::SeqCst);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        let (raw, sr, err) = {
            let mut s = self.shared.lock().unwrap();
            s.live_available = false;
            s.raw_level = 0.0;
            let raw = std::mem::take(&mut s.samples);
            let sr = s.source_sr;
            let err = s.error.take();
            (raw, sr, err)
        };
        if let Some(e) = err {
            if raw.is_empty() {
                return Err(e);
            }
        }
        if raw.is_empty() {
            return Ok(Vec::new());
        }
        if sr == TARGET_SAMPLE_RATE || sr == 0 {
            Ok(raw)
        } else {
            Ok(resample_poly(&raw, TARGET_SAMPLE_RATE, sr))
        }
    }

    pub fn sample_bars(&mut self, demo_mode: bool) -> [f32; BAR_COUNT] {
        let t = self.start_ts.elapsed().as_secs_f32();
        let mid = (BAR_COUNT - 1) as f32 / 2.0;
        let is_active = self.active.load(Ordering::Relaxed);

        let (live, history, raw) = {
            let mut s = self.shared.lock().unwrap();
            let res = (
                self.meter_enabled && s.live_available && !demo_mode,
                s.peak_history,
                s.raw_level,
            );
            s.raw_level *= 0.86;
            res
        };

        for i in 0..BAR_COUNT {
            let dist = (i as f32 - mid).abs() / mid.max(1.0);
            let envelope = 1.0 - 0.42 * dist.powf(1.6);

            let target = if !is_active && !demo_mode {
                0.12
            } else if live {
                let idx = (BAR_COUNT - 1).saturating_sub((i as f32 - mid).abs() as usize);
                let sample = history[idx.min(BAR_COUNT - 1)].max(raw * 0.72);
                let jitter = 0.06 * (t * 9.5 + i as f32 * 1.15).sin();
                ((0.14 + sample * 0.92 + jitter) * envelope).clamp(0.14, 1.0)
            } else {
                let wave = 0.46
                    + 0.28 * (t * 7.2 + i as f32 * 0.85).sin()
                    + 0.16 * (t * 11.8 - i as f32 * 1.3).sin();
                (wave * envelope).clamp(0.16, 0.95)
            };

            let cur = self.bars[i];
            let alpha = if target > cur { 0.48 } else { 0.22 };
            self.bars[i] = cur + (target - cur) * alpha;
        }

        self.bars
    }
}

fn capture_loop(active: Arc<AtomicBool>, shared: Arc<Mutex<CaptureShared>>, record_audio: bool) {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let com_ok = hr.is_ok();

        if let Err(e) = run_wasapi(&active, &shared, record_audio) {
            if let Ok(mut s) = shared.lock() {
                s.error = Some(format!("麦克风采集失败: {e}"));
            }
        }

        if let Ok(mut s) = shared.lock() {
            s.live_available = false;
        }
        if com_ok {
            CoUninitialize();
        }
    }
}

unsafe fn run_wasapi(
    active: &Arc<AtomicBool>,
    shared: &Arc<Mutex<CaptureShared>>,
    record_audio: bool,
) -> windows::core::Result<()> {
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let device = enumerator.GetDefaultAudioEndpoint(eCapture, eConsole)?;
    let audio_client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;

    let mix_fmt_ptr: *mut WAVEFORMATEX = audio_client.GetMixFormat()?;
    if mix_fmt_ptr.is_null() {
        return Ok(());
    }

    let fmt = *mix_fmt_ptr;
    let is_float = if fmt.wFormatTag == WAVE_FORMAT_IEEE_FLOAT {
        true
    } else if fmt.wFormatTag == WAVE_FORMAT_EXTENSIBLE && fmt.cbSize >= 22 {
        let ext = *(mix_fmt_ptr as *const WAVEFORMATEXTENSIBLE);
        let sub = ext.SubFormat;
        sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
    } else {
        false
    };
    let is_pcm16 = !is_float && (fmt.wFormatTag == WAVE_FORMAT_PCM || fmt.wBitsPerSample == 16);
    let channels = fmt.nChannels.max(1) as usize;
    let sample_rate = fmt.nSamplesPerSec.max(8_000);

    // 100ms shared buffer (100-nanosecond units) to prevent dropouts during spikes
    let init_res = audio_client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        0,
        1_000_000,
        0,
        mix_fmt_ptr,
        None,
    );
    CoTaskMemFree(Some(mix_fmt_ptr as *const _));
    init_res?;

    let capture: IAudioCaptureClient = audio_client.GetService()?;
    audio_client.Start()?;

    if let Ok(mut s) = shared.lock() {
        s.live_available = true;
        s.source_sr = sample_rate;
        if record_audio {
            // Pre-reserve ~10 seconds of mono audio
            s.samples.reserve(sample_rate as usize * 10);
        }
    }

    let mut mono_buf: Vec<f32> = Vec::with_capacity(2048);

    while active.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(12));
        drain_packets(
            &capture,
            channels,
            is_float,
            is_pcm16,
            record_audio,
            &mut mono_buf,
            shared,
        );
    }
    // Final drain to avoid clipping last ~12ms of speech
    drain_packets(
        &capture,
        channels,
        is_float,
        is_pcm16,
        record_audio,
        &mut mono_buf,
        shared,
    );

    let _ = audio_client.Stop();
    Ok(())
}

unsafe fn drain_packets(
    capture: &IAudioCaptureClient,
    channels: usize,
    is_float: bool,
    is_pcm16: bool,
    record_audio: bool,
    mono_buf: &mut Vec<f32>,
    shared: &Arc<Mutex<CaptureShared>>,
) {
    loop {
        let packet_len = capture.GetNextPacketSize().unwrap_or(0);
        if packet_len == 0 {
            break;
        }
        let mut data_ptr: *mut u8 = std::ptr::null_mut();
        let mut num_frames: u32 = 0;
        let mut flags: u32 = 0;
        if capture
            .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
            .is_err()
        {
            break;
        }

        let frames = num_frames as usize;
        mono_buf.clear();
        let silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0
            || data_ptr.is_null()
            || frames == 0;

        let rms = if silent {
            if record_audio && frames > 0 {
                mono_buf.resize(frames, 0.0);
            }
            0.0f32
        } else if is_float {
            let slice = std::slice::from_raw_parts(data_ptr as *const f32, frames * channels);
            let mut sum = 0.0f32;
            let inv_ch = 1.0 / channels as f32;
            if channels == 1 {
                for &v in slice {
                    sum += v * v;
                }
                if record_audio {
                    mono_buf.extend_from_slice(slice);
                }
            } else {
                for chunk in slice.chunks_exact(channels) {
                    let mut m = 0.0f32;
                    for &v in chunk {
                        m += v;
                    }
                    m *= inv_ch;
                    sum += m * m;
                    if record_audio {
                        mono_buf.push(m);
                    }
                }
            }
            (sum / frames as f32).sqrt()
        } else if is_pcm16 {
            let slice = std::slice::from_raw_parts(data_ptr as *const i16, frames * channels);
            let mut sum = 0.0f32;
            let inv_ch = 1.0 / (channels as f32 * 32768.0);
            for chunk in slice.chunks_exact(channels) {
                let mut m = 0.0f32;
                for &v in chunk {
                    m += v as f32;
                }
                m *= inv_ch;
                sum += m * m;
                if record_audio {
                    mono_buf.push(m);
                }
            }
            (sum / frames as f32).sqrt()
        } else {
            0.0f32
        };

        let _ = capture.ReleaseBuffer(num_frames);

        let norm = (rms * 14.0).min(1.0).powf(0.65).min(1.0);
        if let Ok(mut s) = shared.lock() {
            s.raw_level = norm.max(s.raw_level * 0.55);
            s.peak_history.rotate_left(1);
            s.peak_history[BAR_COUNT - 1] = s.raw_level;
            if record_audio && !mono_buf.is_empty() {
                s.samples.extend_from_slice(mono_buf);
            }
        }
    }
}

fn gcd_u32(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.max(1)
}

/// Modified Bessel function of the first kind, order 0 (for Kaiser window).
fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0f64;
    let mut term = 1.0f64;
    let half_x_sq = (x * 0.5) * (x * 0.5);
    for k in 1..=25 {
        term *= half_x_sq / ((k * k) as f64);
        sum += term;
        if term < 1e-12 * sum {
            break;
        }
    }
    sum
}

/// High-quality Kaiser-windowed sinc polyphase resampler matching `scipy.signal.resample_poly`.
pub fn resample_poly(input: &[f32], target_sr: u32, source_sr: u32) -> Vec<f32> {
    if input.is_empty() || target_sr == source_sr || source_sr == 0 || target_sr == 0 {
        return input.to_vec();
    }

    let g = gcd_u32(target_sr, source_sr);
    let up = (target_sr / g) as usize;
    let down = (source_sr / g) as usize;
    if up == down {
        return input.to_vec();
    }

    let window_size = 10usize;
    let max_rate = up.max(down);
    let f_c = 1.0f64 / max_rate as f64;
    let half_len = (window_size * max_rate) as isize;
    let n_taps = (2 * half_len + 1) as usize;
    let beta = 5.0f64;
    let i0_beta = bessel_i0(beta);

    let mut h = vec![0.0f64; n_taps];
    let mut h_sum = 0.0f64;
    for k in 0..n_taps {
        let t = k as isize - half_len;
        let sinc = if t == 0 {
            1.0
        } else {
            let x = std::f64::consts::PI * f_c * t as f64;
            x.sin() / x
        };
        let norm_pos = 2.0 * (t as f64) / ((n_taps - 1) as f64);
        let rad = (1.0 - norm_pos * norm_pos).max(0.0).sqrt();
        let win = bessel_i0(beta * rad) / i0_beta;
        let val = sinc * win;
        h[k] = val;
        h_sum += val;
    }
    let scale = (up as f64) / h_sum;
    let h_f32: Vec<f32> = h.into_iter().map(|v| (v * scale) as f32).collect();

    // Direct polyphase evaluation (avoids allocating `len * up` zero-stuffed buffer!)
    let len_in = input.len();
    let len_out = (len_in * up + down - 1) / down;
    let offset = half_len as usize;
    let mut out = vec![0.0f32; len_out];

    for (out_idx, out_val) in out.iter_mut().enumerate() {
        let y_pos = out_idx * down + offset;
        let phase = y_pos % up;
        // Find input indices `i` such that `k = y_pos - i * up` is in `0..n_taps`
        let max_i = (y_pos / up).min(len_in - 1);
        let min_i = if y_pos >= n_taps {
            (y_pos - (n_taps - 1) + up - 1) / up
        } else {
            0
        };
        let mut acc = 0.0f32;
        let mut k = y_pos - max_i * up;
        // Ensure phase alignment
        debug_assert_eq!(k % up, phase);
        let mut i = max_i;
        loop {
            acc += input[i] * h_f32[k];
            if i == min_i {
                break;
            }
            i -= 1;
            k += up;
        }
        *out_val = acc;
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn resample_48k_to_16k_preserves_sine_wave() {
        let sr = 48_000u32;
        let freq = 440.0f32;
        let n = 4800; // 0.1s
        let src: Vec<f32> = (0..n)
            .map(|i| (2.0 * PI * freq * (i as f32 / sr as f32)).sin())
            .collect();
        let dst = resample_poly(&src, 16_000, sr);
        assert_eq!(dst.len(), 1600);
        // Check interior samples away from boundary transients
        let mut max_err = 0.0f32;
        for i in 100..1500 {
            let expected = (2.0 * PI * freq * (i as f32 / 16_000.0)).sin();
            max_err = max_err.max((dst[i] - expected).abs());
        }
        assert!(max_err < 0.01, "max_err={max_err}");
    }

    #[test]
    fn resample_44100_to_16000_length_and_signal() {
        let sr = 44_100u32;
        let freq = 1000.0f32;
        let src: Vec<f32> = (0..4410)
            .map(|i| (2.0 * PI * freq * (i as f32 / sr as f32)).sin())
            .collect();
        let dst = resample_poly(&src, 16_000, sr);
        assert_eq!(dst.len(), 1600);
        let mut max_err = 0.0f32;
        for i in 150..1450 {
            let expected = (2.0 * PI * freq * (i as f32 / 16_000.0)).sin();
            max_err = max_err.max((dst[i] - expected).abs());
        }
        assert!(max_err < 0.015, "max_err={max_err}");
    }
}
