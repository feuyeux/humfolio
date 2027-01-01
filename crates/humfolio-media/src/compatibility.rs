//! Bounded, cancellable offline fallback for unsupported phone containers.
use super::*;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub(super) fn decode_via_ffmpeg_isolated(
    path: &Path,
    cancelled: &AtomicBool,
) -> Result<DecodedAudio> {
    check_cancelled(cancelled)?;
    let failure = |e: std::io::Error| {
        HumfolioError::new(
            ErrorCode::UnsupportedAudio,
            format!("ffmpeg decode failed: {e}"),
        )
    };
    let mut child = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-nostdin",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            "mov,mp3,wav,aac",
            "-i",
        ])
        .arg(path)
        .args([
            "-t",
            &(MAX_IMPORT_SECONDS + 1).to_string(),
            "-vn",
            "-f",
            "f32le",
            "-acodec",
            "pcm_f32le",
            "-ar",
            "48000",
            "-ac",
            "2",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(failure)?;
    let pipe = child.stdout.take().ok_or_else(|| {
        HumfolioError::new(ErrorCode::UnsupportedAudio, "missing ffmpeg output pipe")
    })?;
    let result = std::thread::scope(|scope| {
        let collect = scope.spawn(move || {
            let mut bytes = Vec::new();
            pipe.take(MAX_IMPORT_SECONDS * SAMPLE_RATE * 8 + 8)
                .read_to_end(&mut bytes)
                .map_err(failure)?;
            Ok::<_, HumfolioError>(bytes)
        });
        let deadline = Instant::now() + Duration::from_secs(120);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) if !cancelled.load(Ordering::Acquire) && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                other => {
                    if child.kill().is_err() && child.try_wait().map_err(failure)?.is_none() {
                        return Err(HumfolioError::new(
                            ErrorCode::UnsupportedAudio,
                            "ffmpeg could not stop",
                        ));
                    }
                    child.wait().map_err(failure)?;
                    check_cancelled(cancelled)?;
                    if let Err(e) = other {
                        return Err(failure(e));
                    }
                    break Err(HumfolioError::new(
                        ErrorCode::UnsupportedAudio,
                        "ffmpeg timeout",
                    ));
                }
            }
        };
        let bytes = collect.join().map_err(|_| {
            HumfolioError::new(ErrorCode::UnsupportedAudio, "ffmpeg output interrupted")
        })??;
        if bytes.len() as u64 > MAX_IMPORT_SECONDS * SAMPLE_RATE * 8 {
            return Err(HumfolioError::new(
                ErrorCode::ClipRange,
                "ffmpeg duration exceeds import limit",
            ));
        }
        if !status?.success() || bytes.is_empty() || !bytes.len().is_multiple_of(8) {
            return Err(HumfolioError::new(
                ErrorCode::UnsupportedAudio,
                "invalid ffmpeg output",
            ));
        }
        Ok(bytes)
    })?;
    let mut interleaved = Vec::with_capacity(result.len() / 4);
    for block in result.chunks(32768) {
        check_cancelled(cancelled)?;
        for &bytes in block.as_chunks::<4>().0 {
            let s = f32::from_le_bytes(bytes);
            if !s.is_finite() {
                return Err(HumfolioError::new(
                    ErrorCode::UnsupportedAudio,
                    "ffmpeg produced non-finite sample",
                ));
            }
            interleaved.push(s);
        }
    }
    Ok(DecodedAudio {
        sample_rate: SAMPLE_RATE,
        channels: 2,
        frame_count: result.len() as u64 / 8,
        interleaved,
    })
}
