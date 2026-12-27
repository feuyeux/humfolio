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

    /// Execute one bounded transcription request in a fresh isolated OS child process.
    pub fn transcribe_file(&mut self, req: &WorkerRequest) -> Result<WorkerTranscription> {
        let req_bytes = serde_json::to_vec(req).map_err(|e| {
            HumfolioError::new(
                ErrorCode::ModelUnavailable,
                format!("failed to encode worker request: {e}"),
            )
        })?;
        if req_bytes.len() > MAX_IPC_MSG_BYTES {
            return Err(HumfolioError::new(
                ErrorCode::ModelUnavailable,
                format!(
                    "worker request exceeds {MAX_IPC_MSG_BYTES}-byte IPC cap ({} bytes)",
                    req_bytes.len()
                ),
            ));
        }

        let mut child = match Command::new(&self.worker_binary)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(err) => {
                self.restarts += 1;
                return Err(HumfolioError::new(
                    ErrorCode::ModelUnavailable,
                    format!(
                        "failed to launch worker '{}': {err}",
                        self.worker_binary.display()
                    ),
                ));
            }
        };

        if let Some(mut stdin) = child.stdin.take() {
            if let Err(err) = stdin.write_all(&req_bytes).and_then(|()| stdin.flush()) {
                let _ = child.kill();
                let _ = child.wait();
                self.restarts += 1;
                return Err(HumfolioError::new(
                    ErrorCode::ModelUnavailable,
                    format!("failed writing IPC request to worker: {err}"),
                ));
            }
        }

        let mut stdout_buf = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            if let Err(err) = stdout
                .take((MAX_IPC_MSG_BYTES + 1) as u64)
                .read_to_end(&mut stdout_buf)
            {
                let _ = child.kill();
                let _ = child.wait();
                self.restarts += 1;
                return Err(HumfolioError::new(
                    ErrorCode::ModelUnavailable,
                    format!("failed reading IPC response from worker: {err}"),
                ));
            }
        }

        let status = match child.wait() {
            Ok(st) => st,
            Err(err) => {
                self.restarts += 1;
                return Err(HumfolioError::new(
                    ErrorCode::ModelUnavailable,
                    format!("failed awaiting worker exit: {err}"),
                ));
            }
        };

        if stdout_buf.len() > MAX_IPC_MSG_BYTES {
            self.restarts += 1;
            return Err(HumfolioError::new(
                ErrorCode::ModelUnavailable,
                format!("worker IPC response exceeded {MAX_IPC_MSG_BYTES}-byte bound"),
            ));
        }

        let resp: WorkerResponse = match serde_json::from_slice(&stdout_buf) {
            Ok(parsed) => parsed,
            Err(err) => {
                self.restarts += 1;
                return Err(HumfolioError::new(
                    ErrorCode::ModelUnavailable,
                    format!("worker crashed or returned invalid JSON (exit={status}): {err}"),
                ));
            }
        };

        if resp.ok && status.success() {
            return Ok(WorkerTranscription {
                raw_notes: resp.raw_notes,
                trimmed_leading_silence_frames: resp.trimmed_leading_silence_frames,
            });
        }

        let mapped_code = resp
            .error_code
            .as_deref()
            .and_then(parse_error_code)
            .unwrap_or(ErrorCode::ModelUnavailable);
        if mapped_code == ErrorCode::ModelUnavailable {
            self.restarts += 1;
        }
        Err(HumfolioError::new(
            mapped_code,
            resp.error_message
                .unwrap_or_else(|| format!("worker failed with status {status}")),
        ))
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
