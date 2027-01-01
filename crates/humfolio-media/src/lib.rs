#![forbid(unsafe_code)]

//! Humfolio audio container probing, streaming decode, 48 kHz normalization,
//! group-delay-compensated resampling, anti-phase channel selection, and quality check (`WP-04`).

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_lossless,
    clippy::fn_params_excessive_bools,
    reason = "Container sample counts and resampler ratios are validated non-negative and bounded by the 50 MiB / 600 s import limits; boolean options are explicit import flags."
)]

mod compatibility;
mod mp4;
mod resample;
pub use resample::{
    resample_cancellable, resample_interleaved_linear_phase, resample_mono_linear_phase,
};
use std::fs::{self, File};
use std::sync::atomic::{AtomicBool, Ordering};

use std::io::Cursor;
use std::io::Seek;
use std::path::Path;

use humfolio_core::{
    allowed_clip_frames, ErrorCode, HumfolioError, OriginKind, Result, SourceClip,
    MAX_IMPORT_BYTES, MAX_IMPORT_SECONDS, SAMPLE_RATE,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

fn check_cancelled(cancelled: &AtomicBool) -> Result<()> {
    if cancelled.load(Ordering::Acquire) {
        return Err(HumfolioError::new(
            ErrorCode::InvalidTransition,
            "audio import cancelled",
        ));
    }
    Ok(())
}

/// Quality inspection findings produced for an analysis clip (`02 §7.1`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioQualityReport {
    pub rms_db: f32,
    pub peak_abs: f32,
    pub clipping_ratio: f32,
    pub voiced_ratio: f32,
    pub selected_channel: Option<usize>,
    pub phase_cancellation_detected: bool,
    pub clipping_warning: bool,
    pub high_noise_warning: bool,
}

/// Decoded and normalized 48 kHz audio buffer.
#[derive(Clone, Debug)]
pub struct DecodedAudio {
    pub sample_rate: u64,
    pub channels: u16,
    /// Interleaved `f32` PCM samples at `48_000 Hz`.
    pub interleaved: Vec<f32>,
    pub frame_count: u64,
}

/// Read-only clip plus derived mono analysis buffer (`I-02`: physical separation).
#[derive(Clone, Debug)]
pub struct PreparedClip {
    pub source_clip: SourceClip,
    /// Interleaved 48 kHz read-only selection audio.
    pub clip_pcm_48k: Vec<f32>,
    /// Mono 16 kHz DC-removed analysis copy (reconstructible from `clip_pcm_48k`).
    pub analysis_mono_16k: Vec<f32>,
    /// Leading silence frames (in 48 kHz frames) trimmed before `analysis_mono_16k[0]`.
    pub trimmed_leading_silence_frames: u64,
    pub quality: AudioQualityReport,
}

/// Layered waveform min/max summary for UI rendering without transferring raw PCM (`02 §2.2`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaveformSummary {
    pub frames_per_bucket: usize,
    pub peaks: Vec<(f32, f32)>,
}

/// Decode an audio file (WAV, MP3, M4A/AAC-LC) via Symphonia with streaming size & duration bounds (`01 R02 / 02 §7.1`).
///
/// Falls back to isolated `ffmpeg` subprocess only if `allow_ffmpeg_fallback` is true and Symphonia
/// rejects an edge AAC-LC/MP4 container (`02 §7.1`).
pub fn decode_file_to_48k(path: &Path, allow_ffmpeg_fallback: bool) -> Result<DecodedAudio> {
    decode_file_to_48k_cancellable(path, allow_ffmpeg_fallback, &AtomicBool::new(false))
}

pub fn decode_file_to_48k_cancellable(
    path: &Path,
    allow_ffmpeg_fallback: bool,
    cancelled: &AtomicBool,
) -> Result<DecodedAudio> {
    check_cancelled(cancelled)?;
    let meta = fs::metadata(path).map_err(|e| {
        HumfolioError::new(
            ErrorCode::UnsupportedAudio,
            format!("cannot read audio metadata {}: {e}", path.display()),
        )
    })?;
    if meta.len() == 0 {
        return Err(HumfolioError::new(
            ErrorCode::UnsupportedAudio,
            "audio file is empty",
        ));
    }
    if meta.len() > MAX_IMPORT_BYTES {
        return Err(HumfolioError::new(
            ErrorCode::ClipRange,
            format!(
                "file size {} bytes exceeds 50 MiB limit ({MAX_IMPORT_BYTES})",
                meta.len()
            ),
        ));
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());

    let mut file = File::open(path).map_err(|e| {
        HumfolioError::new(
            ErrorCode::UnsupportedAudio,
            format!("cannot open audio file {}: {e}", path.display()),
        )
    })?;
    let decode = mp4::edit(&mut file, meta.len()).and_then(|edit| {
        file.rewind()
            .map_err(|e| HumfolioError::new(ErrorCode::UnsupportedAudio, e.to_string()))?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        decode_stream_symphonia(mss, ext.as_deref(), edit, cancelled)
    });
    match decode {
        Ok(audio) => Ok(audio),
        Err(err) if allow_ffmpeg_fallback && err.code == ErrorCode::UnsupportedAudio => {
            compatibility::decode_via_ffmpeg_isolated(path, cancelled)
        }
        Err(err) => Err(err),
    }
}

/// Decode in-memory encoded bytes (WAV/MP3/M4A) via Symphonia with strict 50 MiB / 600 s checks.
pub fn decode_bytes_to_48k(bytes: Vec<u8>, extension_hint: Option<&str>) -> Result<DecodedAudio> {
    if bytes.is_empty() {
        return Err(HumfolioError::new(
            ErrorCode::UnsupportedAudio,
            "audio buffer is empty",
        ));
    }
    if bytes.len() as u64 > MAX_IMPORT_BYTES {
        return Err(HumfolioError::new(
            ErrorCode::ClipRange,
            format!("audio buffer {} bytes exceeds 50 MiB limit", bytes.len()),
        ));
    }
    let edit = mp4::edit(&mut Cursor::new(&bytes), bytes.len() as u64)?;
    let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    decode_stream_symphonia(mss, extension_hint, edit, &AtomicBool::new(false))
}

fn decode_stream_symphonia(
    mss: MediaSourceStream,
    ext_hint: Option<&str>,
    edit: Option<mp4::Edit>,
    cancelled: &AtomicBool,
) -> Result<DecodedAudio> {
    let mut hint = Hint::new();
    if let Some(ext) = ext_hint {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions {
                enable_gapless: true,
                ..Default::default()
            },
            &MetadataOptions::default(),
        )
        .map_err(|e| {
            HumfolioError::new(
                ErrorCode::UnsupportedAudio,
                format!("unsupported or corrupt audio container: {e}"),
            )
        })?;
    let mut format = probed.format;

    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL)
        .ok_or_else(|| {
            HumfolioError::new(
                ErrorCode::UnsupportedAudio,
                "no decodable audio track found",
            )
        })?;
    let track_id = track.id;
    let src_sr = track.codec_params.sample_rate.ok_or_else(|| {
        HumfolioError::new(ErrorCode::UnsupportedAudio, "missing audio sample rate")
    })? as u64;
    let channels = track
        .codec_params
        .channels
        .map(|c| c.count() as u16)
        .unwrap_or(1);
    if !(1..=384_000).contains(&src_sr) || channels == 0 {
        return Err(HumfolioError::new(
            ErrorCode::UnsupportedAudio,
            "unsupported sample rate or channel count",
        ));
    }
    let max_src_frames = MAX_IMPORT_SECONDS.saturating_mul(src_sr);
    let audible = edit
        .filter(|_| track.codec_params.codec == symphonia::core::codecs::CODEC_TYPE_AAC)
        .map(|e| e.interval(src_sr))
        .transpose()?;
    let mut decoded_frames = 0u64;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| {
            HumfolioError::new(
                ErrorCode::UnsupportedAudio,
                format!("unsupported audio codec: {e}"),
            )
        })?;

    let mut raw_interleaved: Vec<f32> = Vec::new();
    let mut total_src_frames: u64 = 0;

    loop {
        check_cancelled(cancelled)?;
        let packet = match format.next_packet() {
            Ok(pkt) => pkt,
            Err(SymphoniaError::IoError(ref io_err))
                if io_err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => {
                return Err(HumfolioError::new(
                    ErrorCode::UnsupportedAudio,
                    format!("corrupt audio packet: {e}"),
                ));
            }
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = decoder.decode(&packet).map_err(|e| {
            HumfolioError::new(
                ErrorCode::UnsupportedAudio,
                format!("audio frame decode failed: {e}"),
            )
        })?;
        let frames = decoded.frames() as u64;
        if frames == 0 {
            continue;
        }
        if decoded.spec().channels.count() != usize::from(channels)
            || u64::from(decoded.spec().rate) != src_sr
        {
            return Err(HumfolioError::new(
                ErrorCode::UnsupportedAudio,
                "unexpected codec format change",
            ));
        }
        let (start, end) = audible.as_ref().map_or((0, frames), |range| {
            (
                range.start.saturating_sub(decoded_frames).min(frames),
                range.end.saturating_sub(decoded_frames).min(frames),
            )
        });
        decoded_frames += frames;
        total_src_frames += end - start;
        if total_src_frames > max_src_frames
            || decoded_frames > max_src_frames + src_sr
            || total_src_frames * u64::from(channels) > 128 * 1024 * 1024
        {
            return Err(HumfolioError::new(
                ErrorCode::ClipRange,
                format!("source audio exceeds {MAX_IMPORT_SECONDS}s duration or memory limit"),
            ));
        }

        let mut sb = SampleBuffer::<f32>::new(decoded.capacity() as u64, *decoded.spec());
        sb.copy_interleaved_ref(decoded);
        let samples = &sb.samples()
            [(start as usize * usize::from(channels))..(end as usize * usize::from(channels))];
        if samples.iter().any(|s| !s.is_finite()) {
            return Err(HumfolioError::new(
                ErrorCode::UnsupportedAudio,
                "audio stream contains NaN or infinite samples",
            ));
        }
        raw_interleaved.extend_from_slice(samples);
    }

    if total_src_frames == 0 || raw_interleaved.is_empty() {
        return Err(HumfolioError::new(
            ErrorCode::UnsupportedAudio,
            "audio track contains zero frames",
        ));
    }

    let normalized = if src_sr == SAMPLE_RATE {
        raw_interleaved
    } else {
        resample_cancellable(
            &raw_interleaved,
            channels as usize,
            src_sr,
            SAMPLE_RATE,
            cancelled,
        )?
    };
    let frame_count = (normalized.len() / channels as usize) as u64;
    Ok(DecodedAudio {
        sample_rate: SAMPLE_RATE,
        channels,
        interleaved: normalized,
        frame_count,
    })
}

/// Slice `[start_frame, end_frame)` into read-only `SourceClip` + mono 16 kHz analysis copy (`I-02`).
pub fn prepare_clip_selection(
    decoded: &DecodedAudio,
    project_id: &str,
    clip_id: &str,
    start_frame: u64,
    end_frame: u64,
    origin_kind: OriginKind,
    created_at: u64,
) -> Result<PreparedClip> {
    prepare_clip_selection_cancellable(
        decoded,
        project_id,
        clip_id,
        start_frame,
        end_frame,
        origin_kind,
        created_at,
        &AtomicBool::new(false),
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "preserve the existing selection contract with one worker cancellation token"
)]
pub fn prepare_clip_selection_cancellable(
    decoded: &DecodedAudio,
    project_id: &str,
    clip_id: &str,
    start_frame: u64,
    end_frame: u64,
    origin_kind: OriginKind,
    created_at: u64,
    cancelled: &AtomicBool,
) -> Result<PreparedClip> {
    check_cancelled(cancelled)?;
    if decoded.sample_rate != SAMPLE_RATE {
        return Err(HumfolioError::new(
            ErrorCode::UnsupportedAudio,
            "decoded buffer must be normalized to 48 kHz",
        ));
    }
    if end_frame > decoded.frame_count || end_frame <= start_frame {
        return Err(HumfolioError::new(
            ErrorCode::ClipRange,
            format!(
                "selection [{start_frame}, {end_frame}) outside decoded frames 0..{}",
                decoded.frame_count
            ),
        ));
    }
    let sel_frames = end_frame - start_frame;
    if !allowed_clip_frames(sel_frames) {
        return Err(HumfolioError::new(
            ErrorCode::ClipRange,
            format!("selection length {sel_frames} frames outside 5-120s bounds"),
        ));
    }

    let ch = decoded.channels as usize;
    if ch == 0
        || decoded.frame_count.checked_mul(ch as u64) != Some(decoded.interleaved.len() as u64)
    {
        return Err(HumfolioError::new(
            ErrorCode::UnsupportedAudio,
            "decoded channel/frame count mismatch",
        ));
    }
    let s_idx = (start_frame as usize) * ch;
    let e_idx = (end_frame as usize) * ch;
    let clip_pcm_48k = decoded.interleaved[s_idx..e_idx].to_vec();

    // Compute immutable clip SHA-256
    let mut hasher = Sha256::new();
    let mut bytes = [0u8; 4096];
    for block in clip_pcm_48k.chunks(1024) {
        check_cancelled(cancelled)?;
        for (&sample, dst) in block.iter().zip(bytes.as_chunks_mut::<4>().0) {
            *dst = sample.to_le_bytes();
        }
        hasher.update(&bytes[..block.len() * 4]);
    }
    let sha256 = hex_lower(&hasher.finalize());

    let source_clip = SourceClip {
        clip_id: clip_id.to_string(),
        project_id: project_id.to_string(),
        source_offset_frames: start_frame,
        frame_count: sel_frames,
        sample_rate: SAMPLE_RATE,
        channels: decoded.channels,
        sha256,
        origin_kind,
        created_at,
    };
    source_clip.validate()?;

    // Build mono analysis copy with anti-phase-cancellation channel selection & DC removal
    let (mut mono_48k, selected_channel, phase_cancellation_detected) =
        select_clear_mono(&clip_pcm_48k, ch);
    check_cancelled(cancelled)?;
    remove_dc(&mut mono_48k);

    let quality = inspect_audio_quality(&mono_48k, selected_channel, phase_cancellation_detected)?;

    // Trim leading silence strictly on analysis copy while recording exact 48 kHz frame offset (`I-02`)
    let trimmed_leading_silence_frames = detect_leading_silence_frames(&mono_48k);
    let trimmed_slice = &mono_48k[trimmed_leading_silence_frames as usize..];
    let analysis_mono_16k = resample_cancellable(trimmed_slice, 1, SAMPLE_RATE, 16_000, cancelled)?;

    Ok(PreparedClip {
        source_clip,
        clip_pcm_48k,
        analysis_mono_16k,
        trimmed_leading_silence_frames,
        quality,
    })
}

/// Build layered waveform peak/valley buckets for efficient UI rendering (`02 §2.2`).
pub fn build_waveform_summary(
    interleaved: &[f32],
    channels: usize,
    buckets: usize,
) -> WaveformSummary {
    let ch = channels.max(1);
    let total_frames = interleaved.len() / ch;
    if total_frames == 0 || buckets == 0 {
        return WaveformSummary {
            frames_per_bucket: 1,
            peaks: Vec::new(),
        };
    }
    let frames_per_bucket = total_frames.div_ceil(buckets);
    let mut peaks = Vec::with_capacity(buckets.min(total_frames));
    let mut f = 0;
    while f < total_frames {
        let end = (f + frames_per_bucket).min(total_frames);
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for frame in f..end {
            let mut sum = 0.0f32;
            for c in 0..ch {
                sum += interleaved[frame * ch + c];
            }
            let v = sum / ch as f32;
            lo = lo.min(v);
            hi = hi.max(v);
        }
        peaks.push((lo, hi));
        f = end;
    }
    WaveformSummary {
        frames_per_bucket,
        peaks,
    }
}

/// Anti-phase-cancellation mono extraction (`02 §7.1`).
fn select_clear_mono(interleaved: &[f32], channels: usize) -> (Vec<f32>, Option<usize>, bool) {
    let frames = interleaved.len() / channels.max(1);
    if channels <= 1 {
        return (interleaved.to_vec(), Some(0), false);
    }
    let mut ch_energy = vec![0.0f64; channels];
    let mut mix = Vec::with_capacity(frames);
    let mut mix_energy = 0.0f64;
    for f in 0..frames {
        let mut acc = 0.0f32;
        for (c, e) in ch_energy.iter_mut().enumerate() {
            let v = interleaved[f * channels + c];
            *e += f64::from(v) * f64::from(v);
            acc += v;
        }
        let m = acc / channels as f32;
        mix_energy += f64::from(m) * f64::from(m);
        mix.push(m);
    }
    let (best_ch, best_e) = ch_energy
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(i, e)| (i, *e))
        .unwrap_or((0, 0.0));

    // If L+R RMS drops below 70% of the strongest channel, channels are out-of-phase -> pick cleanest channel!
    if best_e > 1e-12 && mix_energy.sqrt() < 0.70 * best_e.sqrt() {
        let mut solo = Vec::with_capacity(frames);
        for f in 0..frames {
            solo.push(interleaved[f * channels + best_ch]);
        }
        (solo, Some(best_ch), true)
    } else {
        (mix, None, false)
    }
}

fn remove_dc(samples: &mut [f32]) {
    if samples.is_empty() {
        return;
    }
    let mean = (samples.iter().map(|&s| f64::from(s)).sum::<f64>() / samples.len() as f64) as f32;
    for s in samples.iter_mut() {
        *s -= mean;
    }
}

/// Quality check rejecting silence / brief non-melodic noise with `NO_VOICE`, while allowing quiet singing (`02 §7.1`).
fn inspect_audio_quality(
    mono_48k: &[f32],
    selected_channel: Option<usize>,
    phase_cancellation_detected: bool,
) -> Result<AudioQualityReport> {
    if mono_48k.is_empty() {
        return Err(HumfolioError::new(
            ErrorCode::NoVoice,
            "empty audio segment; no continuous singing detected",
        ));
    }
    let mut sum_sq = 0.0f64;
    let mut peak = 0.0f32;
    let mut clipped = 0usize;
    for &s in mono_48k {
        if !s.is_finite() {
            return Err(HumfolioError::new(
                ErrorCode::UnsupportedAudio,
                "non-finite audio sample",
            ));
        }
        let a = s.abs();
        sum_sq += f64::from(s) * f64::from(s);
        if a > peak {
            peak = a;
        }
        if a >= 0.995 {
            clipped += 1;
        }
    }
    let rms = (sum_sq / mono_48k.len() as f64).sqrt() as f32;
    let rms_db = if rms > 1e-9 {
        20.0 * rms.log10()
    } else {
        -180.0
    };
    let clipping_ratio = clipped as f32 / mono_48k.len() as f32;

    // Truly digital silence (< -72 dBFS peak)
    if peak < 2.5e-4 {
        return Err(HumfolioError::new(
            ErrorCode::NoVoice,
            "no continuous singing detected (silence)",
        ));
    }

    // Short-window (30 ms = 1440 frames) relative voiced-energy & periodicity check
    let win = 1440usize;
    // Ignore isolated full-scale clicks when setting the voice gate. Use
    // the sixth strongest 30ms block, the minimum sustained evidence below.
    let levels: Vec<_> = mono_48k.chunks(win).map(window_rms).collect();
    let mut ordered = levels.clone();
    let rank = levels.len().saturating_sub(6);
    let loud = *ordered.select_nth_unstable_by(rank, f32::total_cmp).1;
    let rel_thresh = (loud * 0.08).max(1.6e-4);
    let mut active_windows = 0usize;
    let mut total_windows = 0usize;
    let mut max_consecutive_active = 0usize;
    let mut cur_consecutive = 0usize;
    let mut zcr_sum = 0.0f32;
    for (chunk, w_rms) in mono_48k.chunks(win).zip(levels) {
        if chunk.len() < win / 2 {
            break;
        }
        total_windows += 1;
        if w_rms >= rel_thresh {
            active_windows += 1;
            cur_consecutive += 1;
            max_consecutive_active = max_consecutive_active.max(cur_consecutive);
            let zc = chunk
                .windows(2)
                .filter(|w| (w[0] >= 0.0) != (w[1] >= 0.0))
                .count();
            zcr_sum += zc as f32 / chunk.len() as f32;
        } else {
            cur_consecutive = 0;
        }
    }
    let voiced_ratio = if total_windows > 0 {
        active_windows as f32 / total_windows as f32
    } else {
        0.0
    };
    let avg_active_zcr = if active_windows > 0 {
        zcr_sum / active_windows as f32
    } else {
        1.0
    };

    // Require at least ~180 ms (6 consecutive 30 ms windows) of sustained non-white-noise energy
    // Pure white noise at 48 kHz has ZCR ~ 0.50; singing vocal fundamentals/harmonics have ZCR << 0.25
    if max_consecutive_active < 6 || avg_active_zcr > 0.35 {
        return Err(HumfolioError::new(
            ErrorCode::NoVoice,
            "no continuous singing detected (only brief transient or broadband noise)",
        ));
    }

    // A sustained mains tone can pass a plain RMS/ZCR gate. Reject only
    // a near-exact 50/60 Hz periodic signal; a voiced C2 remains eligible.
    if avg_active_zcr < 0.0027
        && [960, 800].into_iter().any(|lag| {
            let diff: f64 = mono_48k
                .iter()
                .zip(mono_48k.iter().skip(lag))
                .map(|(a, b)| f64::from(a - b).powi(2))
                .sum();
            diff < sum_sq * 0.0001
        })
    {
        return Err(HumfolioError::new(
            ErrorCode::NoVoice,
            "only steady mains hum detected",
        ));
    }

    Ok(AudioQualityReport {
        rms_db,
        peak_abs: peak,
        clipping_ratio,
        voiced_ratio,
        selected_channel,
        phase_cancellation_detected,
        clipping_warning: clipping_ratio > 0.005,
        high_noise_warning: avg_active_zcr > 0.20,
    })
}

fn window_rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / samples.len().max(1) as f64)
        .sqrt() as f32
}

fn detect_leading_silence_frames(mono_48k: &[f32]) -> u64 {
    const WIN: usize = 480; // 10 ms, always an integral 16 kHz frame offset.
    let levels: Vec<_> = mono_48k.chunks(WIN).map(window_rms).collect();
    let mut start: Vec<_> = levels.iter().take(100).copied().collect();
    start.sort_unstable_by(f32::total_cmp);
    let floor = start.get(start.len() / 50).copied().unwrap_or(0.);
    // When the take opens directly on a quiet pickup, the first second
    // contains no noise-only baseline. Retain this uncertain prefix.
    if levels
        .first()
        .is_some_and(|&r| r >= 1.6e-4 && r >= floor * 0.85)
        && levels.iter().take(3).all(|&r| r >= 1.6e-4)
        && mono_48k
            .iter()
            .take(3 * WIN)
            .zip(mono_48k.iter().skip(1))
            .filter(|(x, y)| x.is_sign_positive() != y.is_sign_positive())
            .count()
            < 90
    {
        return 0;
    }
    // A voice present from frame zero is never its own noise floor. In a
    // low-noise take retain even pickups far below the loudest vowel.
    let reference = levels.iter().copied().fold(0., f32::max);
    let gate = (floor * 2.5).min(reference * 0.035).max(1.6e-4);
    levels
        .windows(3)
        .position(|w| w.iter().all(|&r| r >= gate))
        .map_or(0, |index| (index.saturating_sub(2) * WIN) as u64)
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}
