//! Native Windows WASAPI shared-mode microphone RMS meter (active ONLY during recording).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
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

struct MeterShared {
    live_available: bool,
    raw_level: f32,
    peak_history: [f32; BAR_COUNT],
}

pub struct AudioLevelMeter {
    enabled: bool,
    active: Arc<AtomicBool>,
    shared: Arc<Mutex<MeterShared>>,
    bars: [f32; BAR_COUNT],
    start_ts: Instant,
}

impl AudioLevelMeter {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            active: Arc::new(AtomicBool::new(false)),
            shared: Arc::new(Mutex::new(MeterShared {
                live_available: false,
                raw_level: 0.0,
                peak_history: [0.0; BAR_COUNT],
            })),
            bars: [0.14; BAR_COUNT],
            start_ts: Instant::now(),
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.stop();
        }
    }

    pub fn start(&mut self) {
        self.start_ts = Instant::now();
        {
            let mut s = self.shared.lock().unwrap();
            s.live_available = false;
            s.raw_level = 0.0;
            s.peak_history = [0.0; BAR_COUNT];
        }
        // Stop any prior capture thread briefly, then spin up fresh shared WASAPI capture
        self.active.store(false, Ordering::SeqCst);
        let active = Arc::new(AtomicBool::new(true));
        self.active = Arc::clone(&active);

        if !self.enabled {
            return;
        }

        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("wasapi-meter".into())
            .spawn(move || {
                capture_loop(active, shared);
            })
            .ok();
    }

    pub fn stop(&mut self) {
        self.active.store(false, Ordering::SeqCst);
        let mut s = self.shared.lock().unwrap();
        s.live_available = false;
        s.raw_level = 0.0;
    }

    pub fn sample_bars(&mut self, demo_mode: bool) -> [f32; BAR_COUNT] {
        let t = self.start_ts.elapsed().as_secs_f32();
        let mid = (BAR_COUNT - 1) as f32 / 2.0;
        let is_active = self.active.load(Ordering::Relaxed);

        let (live, history, raw) = {
            let mut s = self.shared.lock().unwrap();
            let res = (s.live_available && !demo_mode, s.peak_history, s.raw_level);
            s.raw_level *= 0.86;
            res
        };

        for i in 0..BAR_COUNT {
            let dist = (i as f32 - mid).abs() / mid.max(1.0);
            let envelope = 1.0 - 0.42 * dist.powf(1.6);

            let target = if !is_active {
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

fn capture_loop(active: Arc<AtomicBool>, shared: Arc<Mutex<MeterShared>>) {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let com_ok = hr.is_ok();

        let _ = run_wasapi(&active, &shared);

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
    shared: &Arc<Mutex<MeterShared>>,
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

    // 40ms shared buffer (100-nanosecond units)
    let init_res = audio_client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        0,
        400_000,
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
    }

    while active.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(16));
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

            let rms = if (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0
                || data_ptr.is_null()
                || num_frames == 0
            {
                0.0f32
            } else {
                let sample_count = num_frames as usize * channels;
                if is_float {
                    let slice = std::slice::from_raw_parts(data_ptr as *const f32, sample_count);
                    let sum: f32 = slice.iter().map(|v| v * v).sum();
                    (sum / sample_count as f32).sqrt()
                } else if is_pcm16 {
                    let slice = std::slice::from_raw_parts(data_ptr as *const i16, sample_count);
                    let sum: f32 = slice
                        .iter()
                        .map(|&v| {
                            let f = v as f32 / 32768.0;
                            f * f
                        })
                        .sum();
                    (sum / sample_count as f32).sqrt()
                } else {
                    0.0
                }
            };

            let _ = capture.ReleaseBuffer(num_frames);

            let norm = (rms * 14.0).min(1.0).powf(0.65).min(1.0);
            if let Ok(mut s) = shared.lock() {
                s.raw_level = norm.max(s.raw_level * 0.55);
                s.peak_history.rotate_left(1);
                s.peak_history[BAR_COUNT - 1] = s.raw_level;
            }
        }
    }

    let _ = audio_client.Stop();
    Ok(())
}
