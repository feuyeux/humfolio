#![forbid(unsafe_code)]

//! Bounded OS-subprocess IPC protocol and host client for `humfolio_infer_worker` (`02 §8.4 / §9`).
//!
//! Keeps transcription execution isolated in a dedicated child process with a strict 64 KiB
//! stdin/stdout JSON envelope so native crashes or invalid payloads never corrupt host state.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use humfolio_core::{ErrorCode, HumfolioError, RawNote, Result};
use serde::{Deserialize, Serialize};

/// Normative IPC message byte cap (`02 §8.4`).
pub const MAX_IPC_MSG_BYTES: usize = 64 * 1024;

/// Stdin JSON request sent from host to `humfolio_infer_worker`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerRequest {
    pub audio_path: PathBuf,
    pub project_id: String,
    pub clip_id: String,
    pub start_frame: u64,
    pub end_frame: u64,
}

/// Stdout JSON response returned by `humfolio_infer_worker`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerResponse {
    pub ok: bool,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub raw_notes: Vec<RawNote>,
    pub trimmed_leading_silence_frames: u64,
}

/// Successful transcription output returned by the isolated OS worker process.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkerTranscription {
    pub raw_notes: Vec<RawNote>,
    pub trimmed_leading_silence_frames: u64,
}

/// Host-side client that spawns `humfolio_infer_worker` as a bounded OS child process (`02 §9 / T-P03`).
#[derive(Clone, Debug)]
pub struct SubprocessWorkerClient {
    worker_binary: PathBuf,
    restarts: usize,
}

impl SubprocessWorkerClient {
    pub fn new(worker_binary: PathBuf) -> Self {
        Self {
            worker_binary,
            restarts: 0,
        }
    }

    /// Locate a sibling `humfolio_infer_worker` executable beside the running binary, if installed.
    pub fn discover_sibling() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?;
        let bin_name = format!("humfolio_infer_worker{}", std::env::consts::EXE_SUFFIX);
        let candidate = dir.join(bin_name);
        candidate.is_file().then(|| Self::new(candidate))
    }

    pub fn worker_binary(&self) -> &Path {
        &self.worker_binary
    }

    pub fn restart_count(&self) -> usize {
        self.restarts
    }

    pub fn transcribe_file(&mut self, req: &WorkerRequest) -> Result<WorkerTranscription> {
        self.transcribe_cancellable(
            req,
            None,
            Default::default(),
            &AtomicBool::new(false),
            Duration::from_secs(180),
        )
    }

    /// A PCM request points to the host's private, immutable selected clip, never the
    /// original import. This also covers microphone recordings and preserves sensitivity.
    pub fn transcribe_cancellable(
        &mut self,
        req: &WorkerRequest,
        pcm_channels: Option<u16>,
        sensitivity: TranscriptionSensitivity,
        cancel: &AtomicBool,
        timeout: Duration,
    ) -> Result<WorkerTranscription> {
        let wire = WireRequest {
            req: req.clone(),
            pcm_channels,
            sensitivity,
        };
        let result = execute(&self.worker_binary, &wire, cancel, timeout);
        if result
            .as_ref()
            .is_err_and(|err| err.code == ErrorCode::ModelUnavailable)
        {
            self.restarts += 1;
        }
        result
    }
}

use crate::{LocalYinTranscriber, ModelConfig, TranscriptionSensitivity};
use humfolio_core::{OriginKind, SAMPLE_RATE};
use humfolio_media::{decode_file_to_48k, prepare_clip_selection, DecodedAudio};
use std::io::{self, BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Serialize, Deserialize)]
struct WireRequest {
    #[serde(flatten)]
    req: WorkerRequest,
    #[serde(default)]
    sensitivity: TranscriptionSensitivity,
    #[serde(default)]
    pcm_channels: Option<u16>,
}

#[derive(Serialize, Deserialize)]
struct Packet {
    sequence: usize,
    more: bool,
    #[serde(flatten)]
    response: WorkerResponse,
}

fn unavailable(err: impl std::fmt::Display) -> HumfolioError {
    HumfolioError::new(
        ErrorCode::ModelUnavailable,
        format!("Inference worker: {err}"),
    )
}

const NOTES_PER_MESSAGE: usize = 96;
const MAX_NOTES: usize = 12_000;

fn encode_packets(mut response: WorkerResponse, mut writer: impl Write) -> Result<()> {
    let notes = std::mem::take(&mut response.raw_notes);
    if notes.len() > MAX_NOTES {
        return Err(unavailable("too many notes"));
    }
    let count = notes.len().div_ceil(NOTES_PER_MESSAGE).max(1);
    for sequence in 0..count {
        let i = sequence * NOTES_PER_MESSAGE;
        response.raw_notes = notes[i..(i + NOTES_PER_MESSAGE).min(notes.len())].to_vec();
        let packet = Packet {
            sequence,
            more: sequence + 1 < count,
            response: response.clone(),
        };
        let bytes = serde_json::to_vec(&packet).map_err(unavailable)?;
        if bytes.len() >= MAX_IPC_MSG_BYTES {
            return Err(unavailable("packet exceeds 64KiB"));
        }
        writer
            .write_all(&bytes)
            .and_then(|()| writer.write_all(b"\n"))
            .map_err(unavailable)?;
    }
    writer.flush().map_err(unavailable)
}

fn read_packets(mut input: impl BufRead) -> Result<WorkerResponse> {
    let mut notes = Vec::new();
    let mut bytes = Vec::new();
    for expected in 0..MAX_NOTES.div_ceil(NOTES_PER_MESSAGE) {
        bytes.clear();
        input
            .by_ref()
            .take(MAX_IPC_MSG_BYTES as u64)
            .read_until(b'\n', &mut bytes)
            .map_err(unavailable)?;
        if bytes.last() != Some(&b'\n') {
            return Err(unavailable("missing or oversized packet"));
        }
        let Packet {
            sequence,
            more,
            mut response,
        } = serde_json::from_slice(&bytes).map_err(unavailable)?;
        if sequence != expected
            || response.raw_notes.len() > NOTES_PER_MESSAGE
            || (more && (!response.ok || response.raw_notes.len() != NOTES_PER_MESSAGE))
        {
            return Err(unavailable("invalid packet sequence"));
        }
        notes.append(&mut response.raw_notes);
        if !more {
            if !input.fill_buf().map_err(unavailable)?.is_empty() {
                return Err(unavailable("trailing bytes"));
            }
            response.raw_notes = notes;
            return Ok(response);
        }
    }
    Err(unavailable("response too long"))
}

fn execute(
    bin: &Path,
    wire: &WireRequest,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<WorkerTranscription> {
    let bytes = serde_json::to_vec(wire).map_err(unavailable)?;
    if bytes.len() > MAX_IPC_MSG_BYTES {
        return Err(unavailable("request exceeds 64KiB"));
    }
    let mut cmd = Command::new(bin);
    cmd.arg("--humfolio-infer-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(unavailable)?;
    let start = Instant::now();
    // Drain stdout concurrently: a valid multi-packet reply can exceed the pipe capacity.
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let io = std::thread::Builder::new()
        .name("humfolio-ipc".into())
        .spawn(move || {
            let result = (|| {
                let mut stdin = stdin.ok_or_else(|| unavailable("missing stdin"))?;
                stdin.write_all(&bytes).map_err(unavailable)?;
                drop(stdin);
                read_packets(BufReader::new(
                    stdout.ok_or_else(|| unavailable("missing stdout"))?,
                ))
            })();
            if tx.send(result).is_err() { /* host cancelled */ }
        });
    let result = (|| {
        io.map_err(unavailable)?;
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    "analysis cancelled",
                ));
            }
            if start.elapsed() >= timeout {
                return Err(unavailable("timed out"));
            }
            if let Some(status) = child.try_wait().map_err(unavailable)? {
                let response = rx
                    .recv_timeout(
                        timeout
                            .saturating_sub(start.elapsed())
                            .min(Duration::from_secs(2)),
                    )
                    .map_err(unavailable)??;
                if !response.ok {
                    let code = response
                        .error_code
                        .as_deref()
                        .and_then(parse_error_code)
                        .unwrap_or(ErrorCode::ModelUnavailable);
                    return Err(HumfolioError::new(
                        code,
                        response.error_message.unwrap_or_else(|| status.to_string()),
                    ));
                }
                let frames = wire.req.end_frame.saturating_sub(wire.req.start_frame);
                if !status.success()
                    || response.raw_notes.is_empty()
                    || response.trimmed_leading_silence_frames > frames
                    || response.raw_notes.iter().any(|n| {
                        n.start_frame >= n.end_frame
                            || n.end_frame > frames
                            || n.midi_pitch > 127
                            || !n.continuous_pitch.is_finite()
                    })
                    || response
                        .raw_notes
                        .windows(2)
                        .any(|pair| pair[0].start_frame > pair[1].start_frame)
                {
                    return Err(unavailable("invalid note or worker exit status"));
                }
                return Ok(WorkerTranscription {
                    raw_notes: response.raw_notes,
                    trimmed_leading_silence_frames: response.trimmed_leading_silence_frames,
                });
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    })();
    if result.is_err() && !matches!(child.try_wait(), Ok(Some(_))) {
        if let Err(e) = child.kill() {
            eprintln!("Inference termination failed: {e}");
        }
        child.wait().map_err(unavailable)?;
    }
    result
}

fn handle_request() -> Result<WorkerTranscription> {
    let mut bytes = Vec::new();
    io::stdin()
        .take((MAX_IPC_MSG_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(unavailable)?;
    if bytes.len() > MAX_IPC_MSG_BYTES {
        return Err(unavailable("request exceeds 64KiB"));
    }
    let WireRequest {
        req,
        pcm_channels,
        sensitivity,
    } = serde_json::from_slice(&bytes).map_err(unavailable)?;
    let audio = if let Some(channels) = pcm_channels {
        if !(1..=2).contains(&channels) || req.start_frame != 0 || req.end_frame > 120 * SAMPLE_RATE
        {
            return Err(unavailable("invalid PCM geometry"));
        }
        let size = req.end_frame * u64::from(channels) * 4;
        let mut pcm = Vec::new();
        std::fs::File::open(&req.audio_path)
            .map_err(unavailable)?
            .take(size + 1)
            .read_to_end(&mut pcm)
            .map_err(unavailable)?;
        if pcm.len() as u64 != size {
            return Err(unavailable("invalid PCM length"));
        }
        DecodedAudio {
            channels,
            sample_rate: SAMPLE_RATE,
            frame_count: req.end_frame,
            interleaved: pcm
                .as_chunks::<4>()
                .0
                .iter()
                .map(|s| f32::from_le_bytes(*s))
                .collect(),
        }
    } else {
        decode_file_to_48k(&req.audio_path, true)?
    };
    let prep = prepare_clip_selection(
        &audio,
        &req.project_id,
        &req.clip_id,
        req.start_frame,
        req.end_frame.min(audio.frame_count),
        OriginKind::Imported,
        1,
    )?;
    let output = LocalYinTranscriber.transcribe_with_sensitivity(
        &prep,
        &ModelConfig::default(),
        sensitivity,
        &AtomicBool::new(false),
    )?;
    Ok(WorkerTranscription {
        raw_notes: output.raw_notes,
        trimmed_leading_silence_frames: prep.trimmed_leading_silence_frames,
    })
}

/// Shared entry for the dedicated executable and a self-hosted desktop child.
pub fn run_worker() -> std::process::ExitCode {
    let response = match handle_request() {
        Ok(out) => WorkerResponse {
            ok: true,
            error_code: None,
            error_message: None,
            raw_notes: out.raw_notes,
            trimmed_leading_silence_frames: out.trimmed_leading_silence_frames,
        },
        Err(err) => WorkerResponse {
            ok: false,
            error_code: Some(err.code.as_str().into()),
            error_message: Some(err.message),
            raw_notes: vec![],
            trimmed_leading_silence_frames: 0,
        },
    };
    let success = response.ok;
    if let Err(err) = encode_packets(response, io::stdout().lock()) {
        eprintln!("{err}");
        return std::process::ExitCode::FAILURE;
    }
    if success {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

fn parse_error_code(code: &str) -> Option<ErrorCode> {
    match code {
        "MIC_DENIED" | "MIC_PERMISSION_DENIED" => Some(ErrorCode::MicDenied),
        "DEVICE_LOST" => Some(ErrorCode::DeviceLost),
        "UNSUPPORTED_AUDIO" => Some(ErrorCode::UnsupportedAudio),
        "CLIP_RANGE" => Some(ErrorCode::ClipRange),
        "NO_VOICE" => Some(ErrorCode::NoVoice),
        "MODEL_UNAVAILABLE" => Some(ErrorCode::ModelUnavailable),
        "LICENSE_UNVERIFIED" => Some(ErrorCode::LicenseUnverified),
        "NOTE_OVERLAP" => Some(ErrorCode::NoteOverlap),
        "MELODY_CHANGED" => Some(ErrorCode::MelodyChanged),
        "INVALID_BEAT_MAP" => Some(ErrorCode::InvalidBeatMap),
        "AUDIO_ALL_MUTED" => Some(ErrorCode::AudioAllMuted),
        "EXPORT_FAILED" => Some(ErrorCode::ExportFailed),
        "STORAGE_FULL" => Some(ErrorCode::StorageFull),
        "STALE_REV" => Some(ErrorCode::StaleRev),
        "REQUEST_CONFLICT" => Some(ErrorCode::RequestConflict),
        "INVALID_TRANSITION" => Some(ErrorCode::InvalidTransition),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn large_reply_is_framed_and_must_be_complete() {
        let mut response = WorkerResponse {
            ok: true,
            error_code: None,
            error_message: None,
            raw_notes: Vec::new(),
            trimmed_leading_silence_frames: 42,
        };
        for i in 0..1800 {
            response.raw_notes.push(RawNote {
                event_id: format!("r{i}"),
                start_frame: i * 400,
                end_frame: (i + 1) * 400,
                midi_pitch: 61,
                continuous_pitch: 61.,
                pitch_curve_ref: None,
                source: humfolio_core::NoteSource::Model,
                doubt_reasons: vec![],
            });
        }
        let mut bytes = Vec::new();
        encode_packets(response.clone(), &mut bytes).unwrap();
        assert!(bytes.len() > MAX_IPC_MSG_BYTES);
        assert!(bytes
            .split(|&b| b == b'\n')
            .all(|packet| packet.len() < MAX_IPC_MSG_BYTES));
        assert_eq!(read_packets(&bytes[..]).unwrap(), response);
        assert!(read_packets(&bytes[0..bytes.len() - 1]).is_err());
        let second = bytes.iter().position(|&b| b == b'\n').unwrap() + 1;
        assert!(read_packets(&bytes[second..]).is_err());
        assert!(read_packets(vec![0; MAX_IPC_MSG_BYTES + 1].as_slice()).is_err());
    }
}
