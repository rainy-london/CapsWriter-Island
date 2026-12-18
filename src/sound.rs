//! Soft, non-blocking in-memory synthesized sound cues via Windows PlaySoundW.

use std::f32::consts::PI;
use std::sync::OnceLock;
use windows::core::PCWSTR;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};

const SAMPLE_RATE: u32 = 44100;

static START_WAV: OnceLock<Vec<u8>> = OnceLock::new();
static STOP_WAV: OnceLock<Vec<u8>> = OnceLock::new();

/// Play a gentle upward two-tone chime when recording starts.
pub fn play_start_cue() {
    let wav = START_WAV.get_or_init(|| {
        // Warm soft D5 -> A5 chime (~115 ms total)
        synth_two_tone_wav(587.33, 880.0, 0.055, 0.065, 0.14)
    });
    play_wav_bytes(wav);
}

/// Play a subtle downward tick when recording finishes.
pub fn play_stop_cue() {
    let wav = STOP_WAV.get_or_init(|| {
        // Crisp soft E5 -> B4 tick (~90 ms total)
        synth_two_tone_wav(659.25, 493.88, 0.042, 0.050, 0.12)
    });
    play_wav_bytes(wav);
}

fn play_wav_bytes(wav: &[u8]) {
    unsafe {
        let _ = PlaySoundW(
            PCWSTR(wav.as_ptr() as *const u16),
            None,
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
    }
}

fn synth_two_tone_wav(f1: f32, f2: f32, dur1: f32, dur2: f32, amp: f32) -> Vec<u8> {
    let n1 = (SAMPLE_RATE as f32 * dur1) as usize;
    let n2 = (SAMPLE_RATE as f32 * dur2) as usize;
    let total = n1 + n2;
    let mut pcm = Vec::with_capacity(total);

    for i in 0..total {
        let (freq, local_t, local_dur) = if i < n1 {
            (f1, i as f32 / SAMPLE_RATE as f32, dur1)
        } else {
            (f2, (i - n1) as f32 / SAMPLE_RATE as f32, dur2)
        };
        let norm = (local_t / local_dur).clamp(0.0, 1.0);
        // Smooth cosine attack + gentle exponential decay to eliminate any audio click
        let attack = (norm / 0.12).min(1.0);
        let env = (0.5 - 0.5 * (PI * attack).cos()) * (-3.4 * norm).exp() * (1.0 - norm.powf(4.0));
        // Fundamental + tiny soft 2nd harmonic for rounded bell-like tone
        let phase = 2.0 * PI * freq * local_t;
        let sample = (phase.sin() * 0.88 + (phase * 2.0).sin() * 0.12) * env * amp;
        let s16 = (sample.clamp(-1.0, 1.0) * 32767.0) as i16;
        pcm.push(s16);
    }

    encode_pcm16_mono_wav(&pcm)
}

fn encode_pcm16_mono_wav(samples: &[i16]) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wav_header_valid() {
        let wav = synth_two_tone_wav(587.33, 880.0, 0.05, 0.06, 0.14);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[36..40], b"data");
        assert!(wav.len() > 2000);
    }
}
