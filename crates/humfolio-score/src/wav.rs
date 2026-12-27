#![forbid(unsafe_code)]

//! Production `48 kHz / 24-bit / stereo` PCM WAV encoder & independent header verifier (`02 §7.5 / T-S03`).

use humfolio_core::{ErrorCode, HumfolioError, Result, SAMPLE_RATE};
use humfolio_synth::RenderedAudio;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WavHeaderInfo {
    pub audio_format: u16,
    pub channels: u16,
    pub sample_rate: u32,
    pub bits_per_sample: u16,
    pub data_bytes: u32,
    pub frame_count: u64,
}

/// Encode `RenderedAudio` into strict `48 kHz / 24-bit / stereo` PCM WAV (`02 §7.5`).
pub fn encode_wav_24bit_stereo(audio: &RenderedAudio) -> Result<Vec<u8>> {
    if audio.sample_rate != SAMPLE_RATE || audio.channels != 2 {
        return Err(HumfolioError::new(
            ErrorCode::ExportFailed,
            format!(
                "WAV export requires 48 kHz stereo, got {} Hz / {} ch",
                audio.sample_rate, audio.channels
            ),
        ));
    }
    let sample_count = audio.stereo_interleaved.len();
    if sample_count == 0 || !sample_count.is_multiple_of(2) {
        return Err(HumfolioError::new(
            ErrorCode::ExportFailed,
            "invalid stereo sample buffer length",
        ));
    }
    let data_bytes = u32::try_from(sample_count * 3).map_err(|_| {
        HumfolioError::new(
            ErrorCode::ExportFailed,
            "WAV output exceeds 4 GiB RIFF limit",
        )
    })?;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&2u16.to_le_bytes()); // stereo
    out.extend_from_slice(&(SAMPLE_RATE as u32).to_le_bytes());
    out.extend_from_slice(&((SAMPLE_RATE as u32) * 6).to_le_bytes()); // byte rate = 48000 * 2 * 3
    out.extend_from_slice(&6u16.to_le_bytes()); // block align = 6 bytes/frame
    out.extend_from_slice(&24u16.to_le_bytes()); // 24-bit
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    let scale = 8_388_607.0f64; // 2^23 - 1
    for &s in &audio.stereo_interleaved {
        if !s.is_finite() {
            return Err(HumfolioError::new(
                ErrorCode::ExportFailed,
                "non-finite sample encountered during WAV encoding",
            ));
        }
        let q = (f64::from(s.clamp(-1.0, 1.0)) * scale).round() as i32;
        let b = q.to_le_bytes();
        out.extend_from_slice(&b[0..3]);
    }
    Ok(out)
}

/// Independent RIFF/WAVE header verifier (`T-S03`).
pub fn inspect_wav_header(bytes: &[u8]) -> Result<WavHeaderInfo> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(HumfolioError::new(
            ErrorCode::ExportFailed,
            "invalid RIFF/WAVE header",
        ));
    }
    let audio_format = u16::from_le_bytes([bytes[20], bytes[21]]);
    let channels = u16::from_le_bytes([bytes[22], bytes[23]]);
    let sample_rate = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
    let bits_per_sample = u16::from_le_bytes([bytes[34], bytes[35]]);
    let data_bytes = u32::from_le_bytes([bytes[40], bytes[41], bytes[42], bytes[43]]);
    let bytes_per_frame = u64::from(channels) * u64::from(bits_per_sample / 8);
    if bytes_per_frame == 0 {
        return Err(HumfolioError::new(
            ErrorCode::ExportFailed,
            "invalid WAV frame geometry",
        ));
    }
    Ok(WavHeaderInfo {
        audio_format,
        channels,
        sample_rate,
        bits_per_sample,
        data_bytes,
        frame_count: u64::from(data_bytes) / bytes_per_frame,
    })
}
