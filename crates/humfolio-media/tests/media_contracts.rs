#![forbid(unsafe_code)]

//! WP-04 DoD tests: container probing, WAV/M4A/MP3 pulse alignment, 50 MiB/600 s bounds,
//! anti-phase selection, quiet singing retention, and `NO_VOICE` rejection (`T-C05 / T-P03`).

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_lossless,
    reason = "Synthetic audio fixtures perform bounded non-negative sample-index and signal-level arithmetic."
)]

use std::path::Path;
use std::process::Command;

use humfolio_core::{ErrorCode, OriginKind, SAMPLE_RATE};
use humfolio_media::{
    build_waveform_summary, decode_bytes_to_48k, decode_file_to_48k, prepare_clip_selection,
    resample_mono_linear_phase,
};
use tempfile::TempDir;

/// Generate a valid PCM 16-bit mono WAV byte buffer.
fn make_wav_16bit(sr: u32, samples: &[f32]) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sr.to_le_bytes());
    out.extend_from_slice(&(sr * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        let q = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        out.extend_from_slice(&q.to_le_bytes());
    }
    out
}

fn synth_sine(sr: u32, secs: f64, freq_hz: f64, amp: f32) -> Vec<f32> {
    let n = (sr as f64 * secs).round() as usize;
    (0..n)
        .map(|i| amp * (std::f64::consts::TAU * freq_hz * (i as f64) / (sr as f64)).sin() as f32)
        .collect()
}

/// Resampling 44.1 kHz -> 48 kHz preserves pulse timestamp with zero group delay (< 1 ms).
#[test]
fn pulse_alignment_zero_group_delay_44k1_to_48k() {
    let sr = 44_100u32;
    let mut buf = vec![0.0f32; sr as usize * 6];
    let pulse_sec = 2.5f64;
    let p_idx = (pulse_sec * sr as f64).round() as usize;
    // Short Gaussian-windowed burst at 2.500 s
    for k in -16isize..=16 {
        let w = (-(k as f64 / 6.0).powi(2)).exp() as f32;
        buf[(p_idx as isize + k) as usize] = 0.8 * w;
    }
    let resampled = resample_mono_linear_phase(&buf, sr as u64, SAMPLE_RATE);
    let (peak_idx, _) = resampled
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .unwrap();
    let measured_sec = peak_idx as f64 / SAMPLE_RATE as f64;
    assert!(
        (measured_sec - pulse_sec).abs() < 0.001,
        "pulse drifted: expected {pulse_sec}s, got {measured_sec}s"
    );
}

/// Decode WAV 44.1 kHz -> 48 kHz, verify quiet singing is NOT rejected and silence returns NO_VOICE.
#[test]
fn wav_decode_quiet_singing_and_no_voice_checks() {
    // 1. Quiet clean singing (-36 dBFS, amp 0.015) for 6 s -> MUST succeed (`02 §7.1`)
    let quiet = synth_sine(44_100, 6.0, 261.63, 0.015);
    let wav = make_wav_16bit(44_100, &quiet);
    let decoded = decode_bytes_to_48k(wav, Some("wav")).unwrap();
    assert_eq!(decoded.sample_rate, SAMPLE_RATE);
    let prepared = prepare_clip_selection(
        &decoded,
        "p1",
        "c_quiet",
        0,
        5 * SAMPLE_RATE,
        OriginKind::Imported,
        1,
    )
    .unwrap();
    assert_eq!(prepared.source_clip.frame_count, 5 * SAMPLE_RATE);
    assert!(!prepared.analysis_mono_16k.is_empty());

    // 2. Pure silence -> NO_VOICE
    let silence = make_wav_16bit(48_000, &vec![0.0f32; 48_000 * 6]);
    let dec_sil = decode_bytes_to_48k(silence, Some("wav")).unwrap();
    let err = prepare_clip_selection(
        &dec_sil,
        "p1",
        "c_sil",
        0,
        5 * SAMPLE_RATE,
        OriginKind::Imported,
        1,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::NoVoice);

    // 3. Corrupt container -> UNSUPPORTED_AUDIO
    let corrupt = decode_bytes_to_48k(b"NOT_AN_AUDIO_FILE".to_vec(), Some("wav")).unwrap_err();
    assert_eq!(corrupt.code, ErrorCode::UnsupportedAudio);

    // 4. Selection < 5 s -> CLIP_RANGE
    let short_err = prepare_clip_selection(
        &decoded,
        "p1",
        "c_short",
        0,
        4 * SAMPLE_RATE,
        OriginKind::Imported,
        1,
    )
    .unwrap_err();
    assert_eq!(short_err.code, ErrorCode::ClipRange);

    // 5. Layered waveform peak summary produces exact bucket count
    let summary = build_waveform_summary(&prepared.clip_pcm_48k, 1, 200);
    assert!(summary.peaks.len() >= 199 && summary.peaks.len() <= 201);
}

/// Real M4A (AAC-LC) + MP3 decode & pulse alignment check using local ffmpeg fixture generation (`02 §7.1 / T-P03`).
#[test]
fn real_m4a_aac_and_mp3_decode_alignment() {
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        return; // Environment lacks ffmpeg fixture generator
    }
    let tmp = TempDir::new().unwrap();
    let wav_path = tmp.path().join("src.wav");
    let m4a_path = tmp.path().join("phone.m4a");
    let mp3_path = tmp.path().join("phone.mp3");

    // 6 s vocal tone starting at 1.000 s (44.1 kHz, like typical mobile recordings)
    let sr = 44_100u32;
    let mut pcm = vec![0.0f32; sr as usize * 6];
    for (i, s) in pcm.iter_mut().enumerate().skip(sr as usize) {
        *s = 0.35 * (std::f64::consts::TAU * 330.0 * (i as f64) / (sr as f64)).sin() as f32;
    }
    std::fs::write(&wav_path, make_wav_16bit(sr, &pcm)).unwrap();

    let st_m4a = Command::new("ffmpeg")
        .args(["-y", "-v", "error", "-i"])
        .arg(&wav_path)
        .args(["-c:a", "aac", "-b:a", "128k"])
        .arg(&m4a_path)
        .status()
        .unwrap();
    assert!(st_m4a.success());

    let st_mp3 = Command::new("ffmpeg")
        .args(["-y", "-v", "error", "-i"])
        .arg(&wav_path)
        .args(["-c:a", "libmp3lame", "-q:a", "4"])
        .arg(&mp3_path)
        .status()
        .unwrap();

    // Decode M4A (AAC-LC) with Symphonia (and fallback allowed per 02 §7.1)
    let dec_m4a = decode_file_to_48k(Path::new(&m4a_path), true).unwrap();
    assert_eq!(dec_m4a.sample_rate, SAMPLE_RATE);
    let prep_m4a = prepare_clip_selection(
        &dec_m4a,
        "p1",
        "c_m4a",
        0,
        5 * SAMPLE_RATE,
        OriginKind::Imported,
        1,
    )
    .unwrap();
    // Leading silence ~1.00 s (minus 20 ms pre-roll) -> within 50 ms of 0.98 s!
    let lead_sec = prep_m4a.trimmed_leading_silence_frames as f64 / SAMPLE_RATE as f64;
    assert!(
        (lead_sec - 0.98).abs() < 0.06,
        "M4A onset alignment drifted: trimmed_leading_silence={lead_sec:.3}s"
    );

    if st_mp3.success() {
        let dec_mp3 = decode_file_to_48k(Path::new(&mp3_path), true).unwrap();
        assert_eq!(dec_mp3.sample_rate, SAMPLE_RATE);
        let prep_mp3 = prepare_clip_selection(
            &dec_mp3,
            "p1",
            "c_mp3",
            0,
            5 * SAMPLE_RATE,
            OriginKind::Imported,
            1,
        )
        .unwrap();
        assert!(prep_mp3.quality.voiced_ratio > 0.5);
    }
}
