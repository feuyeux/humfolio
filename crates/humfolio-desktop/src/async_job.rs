#![forbid(unsafe_code)]
//! One serial worker lane per desktop session. Workers own immutable input snapshots.
//! Only the UI thread may run a commit and only after the four identity fields match.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

use crate::AppController;
use humfolio_core::{ErrorCode, HumfolioError, JobRecord, JobState, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobTaskKind {
    ImportDecode,
    Capture,
    Analyze,
    Arrange,
    PreRenderCache,
    Export,
    SoundFont,
    Demo,
}

impl JobTaskKind {
    fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::ImportDecode => ("正在导入音频", "Importing audio"),
            Self::Capture => ("正在整理录音", "Preparing recording"),
            Self::Analyze => ("正在提取主旋律", "Extracting melody"),
            Self::Arrange => ("正在编曲", "Arranging"),
            Self::PreRenderCache => ("正在准备试听", "Preparing playback"),
            Self::Export => ("正在导出", "Exporting"),
            Self::SoundFont => ("正在加载音色库", "Loading SoundFont"),
            Self::Demo => ("正在准备示例", "Preparing demo"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct JobStatusView {
    pub kind: JobTaskKind,
    pub label: String,
    pub progress: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    project_id: Option<String>,
    base_rev: u64,
    job_id: String,
    request_id: String,
}

#[derive(Clone, Default)]
pub(crate) struct Control {
    pub cancel: Arc<AtomicBool>,
    progress: Arc<AtomicU8>,
}
impl Control {
    pub fn checkpoint(&self, percent: u8) -> Result<()> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "job cancelled",
            ));
        }
        self.progress.store(percent, Ordering::Release);
        Ok(())
    }
}

pub(crate) type Commit = Box<dyn FnOnce(&mut AppController) -> Result<String> + Send>;
type Reply = (Identity, Result<Commit>);
struct Active {
    identity: Identity,
    persisted: bool,
    kind: JobTaskKind,
    control: Control,
    rx: Receiver<Reply>,
    thread: std::thread::JoinHandle<()>,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.control.cancel.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub(crate) struct BackgroundJobManager {
    active: Option<Active>,
    // Holds the lane until a cancelled task actually releases its buffers or child.
    lane: Arc<Mutex<()>>,
}

impl AppController {
    pub fn has_active_job(&self) -> bool {
        self.jobs.active.is_some()
    }

    pub fn job_finished(&self) -> bool {
        self.jobs
            .active
            .as_ref()
            .is_some_and(|job| job.thread.is_finished())
    }

    pub fn active_job_view(&self) -> Option<JobStatusView> {
        let job = self.jobs.active.as_ref()?;
        let (zh, en) = job.kind.label();
        Some(JobStatusView {
            kind: job.kind,
            label: if self.active_locale() == humfolio_core::Locale::Zh {
                zh
            } else {
                en
            }
            .into(),
            progress: f32::from(job.control.progress.load(Ordering::Acquire)) / 100.,
        })
    }

    pub(crate) fn require_idle(&self) -> Result<()> {
        if self.has_active_job() || self.is_recording() {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "another task is running",
            ));
        }
        Ok(())
    }

    pub(crate) fn cancel_preview_job(&mut self) {
        if self
            .jobs
            .active
            .as_ref()
            .is_some_and(|job| job.kind == JobTaskKind::PreRenderCache)
        {
            if let Some(job) = self.jobs.active.take() {
                job.control.cancel.store(true, Ordering::Release);
            }
        }
    }

    pub(crate) fn schedule_preview(
        &mut self,
        task: impl FnOnce(&Control) -> Result<Commit> + Send + 'static,
    ) -> Result<()> {
        self.cancel_preview_job();
        self.schedule(JobTaskKind::PreRenderCache, None, task)
    }

    pub(crate) fn schedule(
        &mut self,
        kind: JobTaskKind,
        record: Option<JobRecord>,
        task: impl FnOnce(&Control) -> Result<Commit> + Send + 'static,
    ) -> Result<()> {
        self.require_idle()?;
        let base_rev = self
            .active_project_id
            .as_ref()
            .map(|pid| self.service.project_revision(pid))
            .transpose()?
            .unwrap_or(0);
        let identity = Identity {
            project_id: self.active_project_id.clone(),
            base_rev,
            job_id: record
                .as_ref()
                .map_or_else(|| uuid::Uuid::new_v4().to_string(), |j| j.job_id.clone()),
            request_id: record
                .as_ref()
                .map_or_else(crate::workflow::new_req, |j| j.request_id.clone()),
        };
        let persisted = record.is_some();
        if let Some(job) = record {
            if job.base_rev != base_rev || Some(job.project_id) != identity.project_id {
                self.service.fail_job(&job.job_id, ErrorCode::StaleRev)?;
                return Err(HumfolioError::stale_rev(job.base_rev, base_rev));
            }
            self.service.mark_job_running(&job.job_id, 0.05)?;
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let control = Control::default();
        let worker = control.clone();
        let token = identity.clone();
        let lane = Arc::clone(&self.jobs.lane);
        let launched = std::thread::Builder::new()
            .name(format!("humfolio-{kind:?}"))
            .spawn(move || {
                let _guard = lane
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let result = worker.checkpoint(5).and_then(|()| task(&worker));
                if tx.send((token, result)).is_err() && !worker.cancel.load(Ordering::Acquire) {
                    eprintln!("Desktop job receiver disconnected");
                }
            });
        let thread = match launched {
            Ok(thread) => thread,
            Err(e) => {
                if persisted {
                    self.service
                        .fail_job(&identity.job_id, ErrorCode::ModelUnavailable)?;
                }
                return Err(HumfolioError::new(
                    ErrorCode::ModelUnavailable,
                    e.to_string(),
                ));
            }
        };
        self.jobs.active = Some(Active {
            identity,
            kind,
            persisted,
            control,
            rx,
            thread,
        });
        Ok(())
    }

    fn verify_reply(&self, job: &Active, token: &Identity) -> Result<()> {
        if token != &job.identity || self.active_project_id != token.project_id {
            return Err(HumfolioError::new(ErrorCode::StaleRev, "job superseded"));
        }
        if let Some(pid) = &token.project_id {
            let rev = self.service.project_revision(pid)?;
            if rev != token.base_rev {
                return Err(HumfolioError::stale_rev(token.base_rev, rev));
            }
            if job.persisted {
                let live = self.service.query_job(&token.job_id)?;
                if live.request_id != token.request_id
                    || live.project_id != *pid
                    || live.base_rev != rev
                    || live.state != JobState::Running
                {
                    return Err(HumfolioError::new(
                        ErrorCode::StaleRev,
                        "job no longer current",
                    ));
                }
            }
        }
        job.control.checkpoint(100)
    }

    pub fn poll_async_job(&mut self) -> Option<Result<String>> {
        let reply = match self.jobs.active.as_ref()?.rx.try_recv() {
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(HumfolioError::new(
                ErrorCode::ModelUnavailable,
                "background worker terminated unexpectedly",
            )),
            Ok(reply) => Ok(reply),
        };
        let job = self.jobs.active.take()?;
        let result = reply.and_then(|(token, output)| {
            self.verify_reply(&job, &token)?;
            let commit = output?;
            commit(self)
        });
        if let Err(err) = &result {
            self.record_error(err);
            if job.persisted {
                if let Err(failure) = self.service.fail_job(&job.identity.job_id, err.code) {
                    self.record_error(&failure);
                }
            }
        }
        Some(result)
    }

    pub fn cancel_async_job(&mut self) -> Result<()> {
        if let Some(job) = self.jobs.active.take() {
            job.control.cancel.store(true, Ordering::Release);
            if job.kind == JobTaskKind::Capture {
                self.recording_feedback = crate::RecordingFeedback::Cancelled;
            }
            if job.persisted {
                self.service.cancel_job(&job.identity.job_id)?;
            }
        }
        Ok(())
    }
}
