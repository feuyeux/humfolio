#![forbid(unsafe_code)]

//! Non-blocking background transcription job runner (`JobDialog` support + cooperative cancel).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;

use humfolio_core::quantize::{quantize_raw_notes, QuantizeOptions};
use humfolio_core::{Draft, ErrorCode, HumfolioError, Meter, Result};
use humfolio_infer::{LocalYinTranscriber, ModelConfig, TranscriptionSensitivity};
use humfolio_media::PreparedClip;

/// Snapshot of an in-flight background job exposed cleanly to UI views.
#[derive(Clone, Debug, PartialEq)]
pub struct JobStatusView {
    pub label: String,
    pub progress: f32,
}

pub(crate) struct AnalyzeJobPayload {
    pub project_id: String,
    pub job_id: String,
    pub prep: PreparedClip,
    pub draft: Draft,
}

pub(crate) struct AnalyzeJobRequest {
    pub label: String,
    pub project_id: String,
    pub job_id: String,
    pub clip_id: String,
    pub draft_id: String,
    pub prep: PreparedClip,
    pub bpm: Option<u16>,
    pub meter: Meter,
    pub sensitivity: TranscriptionSensitivity,
}

pub(crate) struct ActiveAsyncJob {
    pub label: String,
    pub progress: Arc<Mutex<f32>>,
    pub cancel: Arc<AtomicBool>,
    pub rx: Receiver<Result<AnalyzeJobPayload>>,
}

impl ActiveAsyncJob {
    pub fn snapshot(&self) -> JobStatusView {
        let p = self.progress.lock().map_or(0.0, |g| *g).clamp(0.0, 1.0);
        JobStatusView {
            label: self.label.clone(),
            progress: p,
        }
    }

    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn try_poll(&self) -> Option<Result<AnalyzeJobPayload>> {
        match self.rx.try_recv() {
            Ok(res) => Some(res),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(HumfolioError::new(
                ErrorCode::ModelUnavailable,
                "background analysis worker terminated unexpectedly",
            ))),
        }
    }
}

/// Spawn a cooperative background transcription + quantization job over a bounded 1-slot channel.
pub(crate) fn spawn_analyze_job(req: AnalyzeJobRequest) -> ActiveAsyncJob {
    let progress = Arc::new(Mutex::new(0.15_f32));
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::sync_channel(1);

    let p_worker = Arc::clone(&progress);
    let c_worker = Arc::clone(&cancel);
    let label = req.label;

    thread::spawn(move || {
        let res = (|| -> Result<AnalyzeJobPayload> {
            if c_worker.load(Ordering::Relaxed) {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    "analysis cancelled",
                ));
            }
            if let Ok(mut g) = p_worker.lock() {
                *g = 0.45;
            }
            let inferred = LocalYinTranscriber.transcribe_with_sensitivity(
                &req.prep,
                &ModelConfig::default(),
                req.sensitivity,
                &c_worker,
            )?;
            if c_worker.load(Ordering::Relaxed) {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    "analysis cancelled",
                ));
            }
            if let Ok(mut g) = p_worker.lock() {
                *g = 0.85;
            }
            let opts = QuantizeOptions {
                override_bpm: req.bpm,
                allow_sixteenth_grid: true,
                override_meter: Some(req.meter),
                ..Default::default()
            };
            let q = quantize_raw_notes(
                &req.project_id,
                &req.draft_id,
                &req.clip_id,
                &inferred.raw_notes,
                &opts,
            )?;
            if let Ok(mut g) = p_worker.lock() {
                *g = 1.0;
            }
            Ok(AnalyzeJobPayload {
                project_id: req.project_id,
                job_id: req.job_id,
                prep: req.prep,
                draft: q.draft,
            })
        })();
        if let Err(err) = tx.send(res) {
            eprintln!("background analyze job receiver dropped: {err}");
        }
    });

    ActiveAsyncJob {
        label,
        progress,
        cancel,
        rx,
    }
}
