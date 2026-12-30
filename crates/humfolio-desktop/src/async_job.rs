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
    pub job_id: String,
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
    let job_id = req.job_id;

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
                prep: req.prep,
                draft: q.draft,
            })
        })();
        if tx.send(res).is_err() && !c_worker.load(Ordering::Relaxed) {
            eprintln!("background analyze job receiver dropped");
        }
    });

    ActiveAsyncJob {
        job_id,
        label,
        progress,
        cancel,
        rx,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AppController, StepPage};
    use humfolio_core::JobState;
    use humfolio_project::DataDir;

    // Queue the reply explicitly so cancellation between enqueue and polling is deterministic.
    fn prepare_job(
        app: &mut AppController,
    ) -> (String, mpsc::SyncSender<Result<AnalyzeJobPayload>>) {
        let snap = app.current_snapshot().unwrap();
        let p = snap.project;
        let job = app
            .service
            .submit_analyze(
                &crate::workflow::new_req(),
                &p.project_id,
                p.rev,
                p.active_clip_id.as_deref().unwrap(),
                None,
                None,
            )
            .unwrap();
        app.service.mark_job_running(&job.job_id, 0.8).unwrap();
        let (tx, rx) = mpsc::sync_channel(1);
        app.active_job = Some(ActiveAsyncJob {
            job_id: job.job_id.clone(),
            label: String::new(),
            progress: Arc::new(Mutex::new(0.8)),
            cancel: Arc::new(AtomicBool::new(false)),
            rx,
        });
        (job.job_id, tx)
    }

    #[test]
    fn cancellation_discards_even_a_queued_success() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = AppController::open(DataDir::at(tmp.path().into()).unwrap(), vec![]).unwrap();
        app.load_builtin_demo().unwrap();
        app.step = StepPage::Record;
        let before = app.current_snapshot().unwrap();
        let (id, tx) = prepare_job(&mut app);
        let mut draft = before.drafts[0].clone();
        draft.draft_id = "late".into();
        tx.send(Ok(AnalyzeJobPayload {
            prep: app.active_prepared_clip.clone().unwrap(),
            draft,
        }))
        .unwrap();
        app.cancel_async_job().unwrap();
        assert_eq!(
            app.service.query_job(&id).unwrap().state,
            JobState::Cancelled
        );
        assert!(!app.has_active_job());
        assert!(app.poll_async_job().is_none());
        assert_eq!(app.step, StepPage::Record);
        assert_eq!(app.current_snapshot().unwrap().project, before.project);
    }

    #[test]
    fn worker_failure_and_disconnect_end_the_service_job() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = AppController::open(DataDir::at(tmp.path().into()).unwrap(), vec![]).unwrap();
        app.load_builtin_demo().unwrap();
        for code in [ErrorCode::NoVoice, ErrorCode::ModelUnavailable] {
            let (id, tx) = prepare_job(&mut app);
            if code == ErrorCode::NoVoice {
                tx.send(Err(HumfolioError::new(code, "empty"))).unwrap();
            }
            drop(tx);
            assert_eq!(app.poll_async_job().unwrap().unwrap_err().code, code);
            let job = app.service.query_job(&id).unwrap();
            assert_eq!(job.state, JobState::Failed);
            assert_eq!(job.error_code, Some(code));
            assert!(!app.has_active_job());
        }
    }
}
