#![forbid(unsafe_code)]

//! Normative `ProjectService` enforcing dual state machines (`02 §8.3`),
//! command contracts (`02 §8.4`), `(projectId, requestId)` idempotency & `baseRev` fencing (`I-06`),
//! atomic saves (`I-07`), and melody protection (`I-01`).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use humfolio_core::{
    Arrangement, BeatAnchor, BeatMap, Draft, DraftEditor, EditOp, EditResult, ErrorCode,
    ExportFormat, ExportRecord, HumfolioError, JobKind, JobRecord, JobState, Melody, Meter,
    PlaybackMode, Project, ProjectStatus, Result, ScoreNote, SourceClip, Style,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::layout::{atomic_write_bytes, DataDir, StagedWrite, SweepReport, WriteFault};
use crate::store::{
    read_project_snapshot, write_project_snapshot, CatalogDb, IdempotencyEntry, ProjectSnapshot,
};

/// Normative `Arrange` request matching `02 §8.4` JSON contract.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArrangeRequest {
    pub request_id: String,
    pub base_rev: u64,
    pub melody_id: String,
    pub style: Style,
    pub seed: u64,
    #[serde(default)]
    pub fixed_bars: Vec<u32>,
    #[serde(default)]
    pub target_bars: Vec<u32>,
    pub parent_arrangement_id: Option<String>,
}

/// Normative `JobEvent` broadcast for UI stale/cross-project filtering (`02 §8.4`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobEvent {
    pub project_id: String,
    pub job_id: String,
    pub request_id: String,
    pub state: JobState,
    pub base_rev: u64,
    pub rev: u64,
    pub error_code: Option<ErrorCode>,
    pub result: Option<serde_json::Value>,
}

#[derive(Clone)]
pub(crate) struct LiveProject {
    pub(crate) session_id: String,
    pub(crate) project: Project,
    pub(crate) clips: HashMap<String, SourceClip>,
    pub(crate) editors: HashMap<String, DraftEditor>,
    pub(crate) melodies: HashMap<String, Melody>,
    pub(crate) beat_maps: HashMap<String, BeatMap>,
    pub(crate) arrangements: HashMap<String, Arrangement>,
    pub(crate) exports: HashMap<String, ExportRecord>,
    pub(crate) jobs: HashMap<String, JobRecord>,
    /// `(requestId -> IdempotencyEntry)` scoped to this project.
    pub(crate) idempotency: HashMap<String, IdempotencyEntry>,
    /// Stale-analysis candidates kept separate so they never overwrite active draft (`T-A02`).
    pub(crate) stale_candidates: Vec<Draft>,
    pub(crate) next_melody_version: u32,
}

impl LiveProject {
    fn job_mut(&mut self, job_id: &str) -> Result<&mut JobRecord> {
        self.jobs.get_mut(job_id).ok_or_else(|| {
            HumfolioError::new(
                ErrorCode::InvalidTransition,
                format!("unknown job '{job_id}'"),
            )
        })
    }

    fn to_snapshot(&self) -> ProjectSnapshot {
        let mut drafts: Vec<Draft> = self.editors.values().map(|e| e.draft().clone()).collect();
        drafts.sort_by(|a, b| a.draft_id.cmp(&b.draft_id));
        let mut melodies: Vec<Melody> = self.melodies.values().cloned().collect();
        melodies.sort_by_key(|m| m.version_no());
        ProjectSnapshot {
            project: self.project.clone(),
            clips: self.clips.values().cloned().collect(),
            drafts,
            melodies,
            beat_maps: self.beat_maps.values().cloned().collect(),
            arrangements: self.arrangements.values().cloned().collect(),
            exports: self.exports.values().cloned().collect(),
            jobs: self.jobs.values().cloned().collect(),
            idempotency: if self.project.saved {
                self.idempotency.values().cloned().collect()
            } else {
                Vec::new()
            },
        }
    }
}

/// Off-thread staging capability. The service re-checks the actual destination on
/// publication, so switching projects or saving mid-job cannot redirect a write.
#[derive(Debug)]
pub struct ClipStaging {
    project_id: String,
    directory: PathBuf,
    fault: WriteFault,
}

#[derive(Debug)]
pub struct StagedClip {
    clip: SourceClip,
    file: StagedWrite,
}

impl StagedClip {
    pub fn pcm_path(&self) -> &Path {
        self.file.temporary_path()
    }
}

impl ClipStaging {
    pub fn stage(self, clip: SourceClip, pcm_bytes: &[u8]) -> Result<StagedClip> {
        verify_clip_pcm(&clip, pcm_bytes)?;
        validate_clip_id(&clip, &self.project_id)?;
        let target = self.directory.join(format!("{}.f32.pcm", clip.clip_id));
        Ok(StagedClip {
            clip,
            file: StagedWrite::stage(&target, pcm_bytes, self.fault)?,
        })
    }
}

#[derive(Debug)]
pub struct ExportStaging {
    path: PathBuf,
    fault: WriteFault,
}

#[derive(Debug)]
pub struct StagedExport(StagedWrite);

impl ExportStaging {
    pub fn stage(self, bytes: &[u8]) -> Result<StagedExport> {
        StagedWrite::stage(&self.path, bytes, self.fault).map(StagedExport)
    }
}

enum Artifact<'a> {
    Bytes(&'a Path, &'a [u8]),
    Staged(StagedExport),
}

impl Artifact<'_> {
    fn stage(self, fault: WriteFault) -> Result<StagedWrite> {
        match self {
            Self::Bytes(path, bytes) => StagedWrite::stage(path, bytes, fault)
                .map_err(|e| HumfolioError::new(ErrorCode::ExportFailed, e.message)),
            Self::Staged(staged) => Ok(staged.0),
        }
    }
}

/// Local command service owning project transactions, job lifecycle, and disk persistence.
#[expect(
    missing_debug_implementations,
    reason = "owns transactional redb and live editing state without a side-effect-free Debug view"
)]
pub struct ProjectService {
    data_dir: DataDir,
    catalog: CatalogDb,
    session_id: String,
    live: HashMap<String, LiveProject>,
    /// Index from `job_id -> project_id` for O(1) `QueryJob / CancelJob`.
    job_owner: HashMap<String, String>,
    /// Fault injection for `T-A03` disk-full / mid-write crash verification.
    write_fault: WriteFault,
}

impl Drop for ProjectService {
    fn drop(&mut self) {
        if let Err(err) = self.close_temp_session() {
            eprintln!("Temporary session cleanup failed: {err}");
        }
    }
}

impl ProjectService {
    pub fn open(data_dir: DataDir) -> Result<(Self, SweepReport)> {
        let session_id = format!("sess_{}", Uuid::new_v4().simple());
        // The catalog lock is also the exclusive lease on this data directory.
        // A rejected second launch must never sweep a live session.
        let catalog = CatalogDb::open(&data_dir.catalog_db_path())?;
        let sweep = data_dir.startup_sweep(Some(&session_id))?;
        Ok((
            Self {
                data_dir,
                catalog,
                session_id,
                live: HashMap::new(),
                job_owner: HashMap::new(),
                write_fault: WriteFault::None,
            },
            sweep,
        ))
    }

    pub fn data_dir(&self) -> &DataDir {
        &self.data_dir
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn set_write_fault(&mut self, fault: WriteFault) {
        self.write_fault = fault;
    }

    /// Close current temporary session cleanly, removing unsaved temp directories (`I-07 / T-A05`).
    pub fn close_temp_session(&mut self) -> Result<()> {
        let unsaved_ids: Vec<String> = self
            .live
            .iter()
            .filter(|(_, lp)| !lp.project.saved)
            .map(|(id, _)| id.clone())
            .collect();
        for pid in unsaved_ids {
            self.live.remove(&pid);
        }
        let dir = self.data_dir.tmp_session_dir(&self.session_id);
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|e| {
                HumfolioError::new(
                    ErrorCode::StorageFull,
                    format!("failed to clean temp session {}: {e}", dir.display()),
                )
            })?;
        }
        Ok(())
    }

    /// `CreateProject`: initializes a new `TempEmpty` project with `rev = 1` (`02 §8.3`).
    pub fn create_project(&mut self, request_id: &str, title: Option<&str>) -> Result<Project> {
        let now = now_secs();
        let project_id = format!("prj_{}", Uuid::new_v4().simple());
        let session_proj_dir = self
            .data_dir
            .tmp_session_dir(&self.session_id)
            .join(&project_id);
        fs::create_dir_all(session_proj_dir.join("clips")).map_err(|e| {
            HumfolioError::new(
                ErrorCode::StorageFull,
                format!("create temp dir failed: {e}"),
            )
        })?;
        let project = Project {
            project_id: project_id.clone(),
            title: title.unwrap_or("Untitled").to_string(),
            rev: 1,
            status: ProjectStatus::TempEmpty,
            saved: false,
            active_clip_id: None,
            active_draft_id: None,
            active_melody_id: None,
            active_arrangement_id: None,
            selected_arrangements: Default::default(),
            selected_beat_maps: Default::default(),
            created_at: now,
            updated_at: now,
        };
        let mut idem = HashMap::new();
        idem.insert(
            request_id.to_string(),
            IdempotencyEntry {
                request_id: request_id.to_string(),
                operation: "CreateProject".into(),
                payload_hash: hash_json(&serde_json::json!({ "title": title })),
                response_json: serde_json::to_value(&project).unwrap_or_default(),
                created_at: now,
            },
        );
        self.live.insert(
            project_id,
            LiveProject {
                session_id: self.session_id.clone(),
                project: project.clone(),
                clips: HashMap::new(),
                editors: HashMap::new(),
                melodies: HashMap::new(),
                beat_maps: HashMap::new(),
                arrangements: HashMap::new(),
                exports: HashMap::new(),
                jobs: HashMap::new(),
                idempotency: idem,
                stale_candidates: Vec::new(),
                next_melody_version: 1,
            },
        );
        Ok(project)
    }

    /// `RecordClip` / `ImportClip`: stores read-only 48 kHz clip, transitions to `HasClip` (`02 §8.3`).
    pub fn commit_clip(
        &mut self,
        request_id: &str,
        project_id: &str,
        base_rev: u64,
        clip: SourceClip,
        pcm_bytes: &[u8],
    ) -> Result<(SourceClip, u64)> {
        self.ensure_not_tombstoned(project_id)?;
        verify_clip_pcm(&clip, pcm_bytes)?;
        self.install_clip(request_id, project_id, base_rev, clip, |path, fault| {
            atomic_write_bytes(path, pcm_bytes, fault)
        })
    }

    pub fn clip_staging(&self, project_id: &str) -> Result<ClipStaging> {
        let lp = self
            .live
            .get(project_id)
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "unknown project"))?;
        let directory = if lp.project.saved {
            self.data_dir.project_clips_dir(project_id)
        } else {
            self.data_dir
                .tmp_session_dir(&lp.session_id)
                .join(project_id)
                .join("clips")
        };
        Ok(ClipStaging {
            project_id: project_id.to_string(),
            directory,
            fault: self.write_fault,
        })
    }

    pub fn commit_staged_clip(
        &mut self,
        request_id: &str,
        project_id: &str,
        base_rev: u64,
        staged: StagedClip,
    ) -> Result<(SourceClip, u64)> {
        self.ensure_not_tombstoned(project_id)?;
        self.install_clip(request_id, project_id, base_rev, staged.clip, |path, _| {
            if path != staged.file.target() {
                return Err(HumfolioError::new(
                    ErrorCode::RequestConflict,
                    "staged clip target changed",
                ));
            }
            staged.file.commit()
        })
    }

    fn install_clip(
        &mut self,
        request_id: &str,
        project_id: &str,
        base_rev: u64,
        clip: SourceClip,
        publish: impl FnOnce(&Path, WriteFault) -> Result<()>,
    ) -> Result<(SourceClip, u64)> {
        validate_clip_id(&clip, project_id)?;
        let payload_hash = hash_json(&serde_json::json!({
            "clipId": clip.clip_id,
            "offset": clip.source_offset_frames,
            "frames": clip.frame_count,
            "sha256": clip.sha256,
        }));
        if let Some(cached) =
            self.check_idempotency(project_id, request_id, "CommitClip", &payload_hash)?
        {
            let out: (SourceClip, u64) = serde_json::from_value(cached).map_err(|e| {
                HumfolioError::new(ErrorCode::StorageFull, format!("cached decode failed: {e}"))
            })?;
            return Ok(out);
        }

        let (is_saved, lp_session_id) = {
            let lp = self.get_live_mut(project_id)?;
            ensure_state_allows(
                lp.project.status,
                &[
                    ProjectStatus::TempEmpty,
                    ProjectStatus::HasClip,
                    ProjectStatus::Drafted,
                    ProjectStatus::Locked,
                ],
                "CommitClip",
            )?;
            ensure_rev(lp.project.rev, base_rev)?;
            if lp.clips.contains_key(&clip.clip_id) {
                return Err(HumfolioError::new(
                    ErrorCode::RequestConflict,
                    "clip identifiers are immutable",
                ));
            }
            (lp.project.saved, lp.session_id.clone())
        };

        let clip_path = if is_saved {
            self.data_dir
                .project_clips_dir(project_id)
                .join(format!("{}.f32.pcm", clip.clip_id))
        } else {
            self.data_dir
                .tmp_session_dir(&lp_session_id)
                .join(project_id)
                .join("clips")
                .join(format!("{}.f32.pcm", clip.clip_id))
        };
        publish(&clip_path, self.write_fault)?;

        self.update_project(project_id, |lp| {
            lp.project.status = ProjectStatus::HasClip;
            lp.project.active_clip_id = Some(clip.clip_id.clone());
            lp.project.rev += 1;
            lp.project.updated_at = now_secs();
            let new_rev = lp.project.rev;
            lp.clips.insert(clip.clip_id.clone(), clip.clone());
            let resp = (clip, new_rev);
            lp.idempotency.insert(
                request_id.to_string(),
                IdempotencyEntry {
                    request_id: request_id.to_string(),
                    operation: "CommitClip".into(),
                    payload_hash,
                    response_json: serde_json::to_value(&resp).unwrap_or_default(),
                    created_at: now_secs(),
                },
            );
            Ok(resp)
        })
    }

    /// `Analyze`: submits idempotent async analysis job (`T-A01 / T-A02`).
    pub fn submit_analyze(
        &mut self,
        request_id: &str,
        project_id: &str,
        base_rev: u64,
        clip_id: &str,
        bpm: Option<u16>,
        meter: Option<Meter>,
    ) -> Result<JobRecord> {
        self.ensure_not_tombstoned(project_id)?;
        let payload_hash = hash_json(&serde_json::json!({
            "clipId": clip_id,
            "bpm": bpm,
            "meter": meter,
        }));
        if let Some(cached) =
            self.check_idempotency(project_id, request_id, "Analyze", &payload_hash)?
        {
            let job: JobRecord = serde_json::from_value(cached).map_err(|e| {
                HumfolioError::new(
                    ErrorCode::StorageFull,
                    format!("cached job decode failed: {e}"),
                )
            })?;
            return Ok(job);
        }

        let job = self.update_project(project_id, |lp| {
            ensure_state_allows(
                lp.project.status,
                &[
                    ProjectStatus::HasClip,
                    ProjectStatus::Drafted,
                    ProjectStatus::Locked,
                ],
                "Analyze",
            )?;
            ensure_rev(lp.project.rev, base_rev)?;
            if !lp.clips.contains_key(clip_id) {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!("clip '{clip_id}' not found in project '{project_id}'"),
                ));
            }

            let job = JobRecord {
                job_id: format!("job_{}", Uuid::new_v4().simple()),
                project_id: project_id.to_string(),
                request_id: request_id.to_string(),
                kind: JobKind::Analyze,
                base_rev,
                payload_hash: payload_hash.clone(),
                state: JobState::Queued,
                progress: 0.0,
                error_code: None,
                result_json: None,
                updated_at: now_secs(),
            };
            lp.jobs.insert(job.job_id.clone(), job.clone());
            lp.idempotency.insert(
                request_id.to_string(),
                IdempotencyEntry {
                    request_id: request_id.to_string(),
                    operation: "Analyze".into(),
                    payload_hash,
                    response_json: serde_json::to_value(&job).unwrap_or_default(),
                    created_at: now_secs(),
                },
            );
            Ok(job)
        })?;
        self.job_owner
            .insert(job.job_id.clone(), project_id.to_string());
        Ok(job)
    }

    /// Move a queued job to `Running`.
    pub fn mark_job_running(&mut self, job_id: &str, progress: f32) -> Result<JobRecord> {
        let project_id = self.owner_of_job(job_id)?;
        self.update_project(&project_id, |lp| {
            let job = lp.jobs.get_mut(job_id).ok_or_else(|| {
                HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!("unknown job '{job_id}'"),
                )
            })?;
            if job.state != JobState::Queued && job.state != JobState::Running {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!("cannot run job in state {:?}", job.state),
                ));
            }
            job.state = JobState::Running;
            job.progress = progress.clamp(0.0, 1.0);
            job.updated_at = now_secs();
            Ok(job.clone())
        })
    }

    /// Complete an `Analyze` job (`Validating -> Succeeded | Failed`).
    ///
    /// Enforces `I-06 / T-A02`: if the project was edited (`rev != job.base_rev`) or deleted/cancelled,
    /// the late analysis result MUST NOT overwrite the active draft (stored only as stale candidate).
    pub fn complete_analyze_job(&mut self, job_id: &str, draft: Draft) -> Result<JobEvent> {
        let project_id = self.owner_of_job(job_id)?;
        if self.catalog.is_tombstoned(&project_id)? {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "project deleted; late analysis discarded",
            ));
        }
        self.update_project(&project_id, |lp| {
            let job = lp.jobs.get_mut(job_id).ok_or_else(|| {
                HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!("unknown job '{job_id}'"),
                )
            })?;
            if job.kind != JobKind::Analyze {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    "invalid analysis job",
                ));
            }
            if job.state == JobState::Cancelled {
                return Ok(JobEvent {
                    project_id: project_id.clone(),
                    job_id: job.job_id.clone(),
                    request_id: job.request_id.clone(),
                    state: JobState::Cancelled,
                    base_rev: job.base_rev,
                    rev: lp.project.rev,
                    error_code: None,
                    result: None,
                });
            }
            if job.state.is_terminal() {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    "job already reached terminal state",
                ));
            }
            job.state = JobState::Validating;

            if lp.project.status == ProjectStatus::Deleting
                || lp.project.status == ProjectStatus::Deleted
            {
                job.state = JobState::Failed;
                job.error_code = Some(ErrorCode::InvalidTransition);
                job.updated_at = now_secs();
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    "project deleting; analysis discarded",
                ));
            }

            // Stale-rev guard (`I-06 / T-A02`): NEVER overwrite newer edits!
            if lp.project.rev != job.base_rev {
                let base_rev = job.base_rev;
                let req_id = job.request_id.clone();
                job.state = JobState::Failed;
                job.error_code = Some(ErrorCode::StaleRev);
                job.updated_at = now_secs();
                lp.stale_candidates.push(draft);
                return Ok(JobEvent {
                    project_id: project_id.clone(),
                    job_id: job_id.to_string(),
                    request_id: req_id,
                    state: JobState::Failed,
                    base_rev,
                    rev: lp.project.rev,
                    error_code: Some(ErrorCode::StaleRev),
                    result: None,
                });
            }

            let draft_id = draft.draft_id.clone();
            lp.editors.insert(draft_id.clone(), DraftEditor::new(draft));
            lp.project.status = ProjectStatus::Drafted;
            lp.project.active_draft_id = Some(draft_id.clone());
            lp.project.rev += 1;
            lp.project.updated_at = now_secs();
            let new_rev = lp.project.rev;

            let result_val = serde_json::json!({ "draftId": draft_id });
            let job = lp.job_mut(job_id)?;
            job.state = JobState::Succeeded;
            job.progress = 1.0;
            job.result_json = Some(result_val.clone());
            job.updated_at = now_secs();
            let event = JobEvent {
                project_id: project_id.clone(),
                job_id: job.job_id.clone(),
                request_id: job.request_id.clone(),
                state: JobState::Succeeded,
                base_rev: job.base_rev,
                rev: new_rev,
                error_code: None,
                result: Some(result_val),
            };
            Ok(event)
        })
    }

    /// `ApplyEdits`: applies normative `EditOp` atomically with `baseRev` & idempotency checks (`02 §8.4`).
    pub fn apply_edits(
        &mut self,
        request_id: &str,
        project_id: &str,
        base_rev: u64,
        draft_id: &str,
        op: EditOp,
    ) -> Result<(EditResult, u64)> {
        self.ensure_not_tombstoned(project_id)?;
        let payload_hash = hash_json(&serde_json::json!({ "draftId": draft_id, "op": op }));
        if let Some(cached) =
            self.check_idempotency(project_id, request_id, "ApplyEdits", &payload_hash)?
        {
            let out: (EditResult, u64) = serde_json::from_value(cached).map_err(|e| {
                HumfolioError::new(
                    ErrorCode::StorageFull,
                    format!("cached edit decode failed: {e}"),
                )
            })?;
            return Ok(out);
        }

        self.update_project(project_id, |lp| {
            ensure_state_allows(lp.project.status, &[ProjectStatus::Drafted], "ApplyEdits")?;
            ensure_rev(lp.project.rev, base_rev)?;
            let editor = lp.editors.get_mut(draft_id).ok_or_else(|| {
                HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!("draft '{draft_id}' not found"),
                )
            })?;
            let edit_res = editor.apply(op)?;
            lp.project.rev += 1;
            lp.project.updated_at = now_secs();
            let new_rev = lp.project.rev;
            let out = (edit_res, new_rev);
            lp.idempotency.insert(
                request_id.to_string(),
                IdempotencyEntry {
                    request_id: request_id.to_string(),
                    operation: "ApplyEdits".into(),
                    payload_hash,
                    response_json: serde_json::to_value(&out).unwrap_or_default(),
                    created_at: now_secs(),
                },
            );
            Ok(out)
        })
    }

    /// `LockMelody`: freezes validated `Draft` into immutable `Melody(vN)` (`01 R07 / I-01 / T-A06`).
    pub fn lock_melody(
        &mut self,
        request_id: &str,
        project_id: &str,
        base_rev: u64,
        draft_id: &str,
    ) -> Result<(Melody, u64)> {
        self.ensure_not_tombstoned(project_id)?;
        let payload_hash = hash_json(&serde_json::json!({ "draftId": draft_id }));
        if let Some(cached) =
            self.check_idempotency(project_id, request_id, "LockMelody", &payload_hash)?
        {
            let out: (Melody, u64) = serde_json::from_value(cached).map_err(|e| {
                HumfolioError::new(
                    ErrorCode::StorageFull,
                    format!("cached lock decode failed: {e}"),
                )
            })?;
            return Ok(out);
        }

        self.update_project(project_id, |lp| {
            ensure_state_allows(lp.project.status, &[ProjectStatus::Drafted], "LockMelody")?;
            ensure_rev(lp.project.rev, base_rev)?;
            let draft = lp
                .editors
                .get(draft_id)
                .ok_or_else(|| {
                    HumfolioError::new(
                        ErrorCode::InvalidTransition,
                        format!("draft '{draft_id}' not found"),
                    )
                })?
                .draft()
                .clone();
            let ver = lp.next_melody_version;
            let melody_id = format!("mel_{}", Uuid::new_v4().simple());
            let melody = Melody::lock_from_draft(&draft, melody_id.clone(), ver, now_secs())?;
            lp.next_melody_version += 1;
            lp.melodies.insert(melody_id.clone(), melody.clone());
            lp.project.status = ProjectStatus::Locked;
            lp.project.active_melody_id = Some(melody_id);
            lp.project.active_arrangement_id = None;
            lp.project.rev += 1;
            lp.project.updated_at = now_secs();
            let new_rev = lp.project.rev;
            let out = (melody, new_rev);
            lp.idempotency.insert(
                request_id.to_string(),
                IdempotencyEntry {
                    request_id: request_id.to_string(),
                    operation: "LockMelody".into(),
                    payload_hash,
                    response_json: serde_json::to_value(&out).unwrap_or_default(),
                    created_at: now_secs(),
                },
            );
            Ok(out)
        })
    }

    /// `ForkDraft`: creates a new editable `Draft` from a locked `Melody` without mutating it (`I-01`).
    pub fn fork_draft(
        &mut self,
        request_id: &str,
        project_id: &str,
        base_rev: u64,
        melody_id: &str,
    ) -> Result<(Draft, u64)> {
        self.ensure_not_tombstoned(project_id)?;
        let payload_hash = hash_json(&serde_json::json!({ "melodyId": melody_id }));
        if let Some(cached) =
            self.check_idempotency(project_id, request_id, "ForkDraft", &payload_hash)?
        {
            let out: (Draft, u64) = serde_json::from_value(cached).map_err(|e| {
                HumfolioError::new(
                    ErrorCode::StorageFull,
                    format!("cached fork decode failed: {e}"),
                )
            })?;
            return Ok(out);
        }

        self.update_project(project_id, |lp| {
            ensure_state_allows(lp.project.status, &[ProjectStatus::Locked], "ForkDraft")?;
            ensure_rev(lp.project.rev, base_rev)?;
            let melody = lp.melodies.get(melody_id).ok_or_else(|| {
                HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!("melody '{melody_id}' not found"),
                )
            })?;
            let clip_id = lp
                .project
                .active_clip_id
                .clone()
                .unwrap_or_else(|| "clip_unknown".into());
            let new_draft_id = format!("dft_{}", Uuid::new_v4().simple());
            let editor = DraftEditor::fork_from_melody(melody, new_draft_id.clone(), clip_id);
            let draft = editor.draft().clone();
            lp.editors.insert(new_draft_id.clone(), editor);
            lp.project.status = ProjectStatus::Drafted;
            lp.project.active_draft_id = Some(new_draft_id);
            // History stays available, but a draft has no playable locked mix yet.
            lp.project.active_melody_id = None;
            lp.project.active_arrangement_id = None;
            lp.project.rev += 1;
            lp.project.updated_at = now_secs();
            let new_rev = lp.project.rev;
            let out = (draft, new_rev);
            lp.idempotency.insert(
                request_id.to_string(),
                IdempotencyEntry {
                    request_id: request_id.to_string(),
                    operation: "ForkDraft".into(),
                    payload_hash,
                    response_json: serde_json::to_value(&out).unwrap_or_default(),
                    created_at: now_secs(),
                },
            );
            Ok(out)
        })
    }

    /// `UpdateBeatMap`: updates timing mapping for a locked `Melody` without altering melody notes (`01 §4`).
    pub fn update_beat_map(
        &mut self,
        request_id: &str,
        project_id: &str,
        base_rev: u64,
        melody_id: &str,
        anchors: Vec<BeatAnchor>,
        residual_p95_ms: Option<f64>,
    ) -> Result<(BeatMap, u64)> {
        self.ensure_not_tombstoned(project_id)?;
        let payload_hash = hash_json(&serde_json::json!({
            "melodyId": melody_id,
            "anchors": anchors,
            "residualP95Ms": residual_p95_ms,
        }));
        if let Some(cached) =
            self.check_idempotency(project_id, request_id, "UpdateBeatMap", &payload_hash)?
        {
            let out: (BeatMap, u64) = serde_json::from_value(cached).map_err(|e| {
                HumfolioError::new(
                    ErrorCode::StorageFull,
                    format!("cached beatmap decode failed: {e}"),
                )
            })?;
            return Ok(out);
        }

        self.update_project(project_id, |lp| {
            ensure_state_allows(lp.project.status, &[ProjectStatus::Locked], "UpdateBeatMap")?;
            ensure_rev(lp.project.rev, base_rev)?;
            if !lp.melodies.contains_key(melody_id) {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!("melody '{melody_id}' not found"),
                ));
            }
            let map_id = format!("bm_{}", Uuid::new_v4().simple());
            let bm = BeatMap::new(
                map_id.clone(),
                project_id.to_string(),
                melody_id.to_string(),
                anchors,
                residual_p95_ms,
                now_secs(),
            )?;
            lp.project
                .selected_beat_maps
                .insert(melody_id.to_owned(), map_id.clone());
            lp.beat_maps.insert(map_id, bm.clone());
            lp.project.rev += 1;
            lp.project.updated_at = now_secs();
            let new_rev = lp.project.rev;
            let out = (bm, new_rev);
            lp.idempotency.insert(
                request_id.to_string(),
                IdempotencyEntry {
                    request_id: request_id.to_string(),
                    operation: "UpdateBeatMap".into(),
                    payload_hash,
                    response_json: serde_json::to_value(&out).unwrap_or_default(),
                    created_at: now_secs(),
                },
            );
            Ok(out)
        })
    }

    /// `Arrange`: submits an idempotent async arrangement job (`02 §8.4`).
    pub fn submit_arrange(&mut self, project_id: &str, req: ArrangeRequest) -> Result<JobRecord> {
        self.ensure_not_tombstoned(project_id)?;
        let payload_hash = hash_json(&req);
        if let Some(cached) =
            self.check_idempotency(project_id, &req.request_id, "Arrange", &payload_hash)?
        {
            let job: JobRecord = serde_json::from_value(cached).map_err(|e| {
                HumfolioError::new(
                    ErrorCode::StorageFull,
                    format!("cached job decode failed: {e}"),
                )
            })?;
            return Ok(job);
        }

        let job = self.update_project(project_id, |lp| {
            ensure_state_allows(lp.project.status, &[ProjectStatus::Locked], "Arrange")?;
            ensure_rev(lp.project.rev, req.base_rev)?;
            if !lp.melodies.contains_key(&req.melody_id) {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!("melody '{}' not found", req.melody_id),
                ));
            }
            if let Some(ref parent_id) = req.parent_arrangement_id {
                if !lp.arrangements.contains_key(parent_id) {
                    return Err(HumfolioError::new(
                        ErrorCode::InvalidTransition,
                        format!("parentArrangementId '{parent_id}' not found"),
                    ));
                }
            }
            let job = JobRecord {
                job_id: format!("job_{}", Uuid::new_v4().simple()),
                project_id: project_id.to_string(),
                request_id: req.request_id.clone(),
                kind: JobKind::Arrange,
                base_rev: req.base_rev,
                payload_hash: payload_hash.clone(),
                state: JobState::Queued,
                progress: 0.0,
                error_code: None,
                result_json: None,
                updated_at: now_secs(),
            };
            lp.jobs.insert(job.job_id.clone(), job.clone());
            lp.idempotency.insert(
                req.request_id,
                IdempotencyEntry {
                    request_id: job.request_id.clone(),
                    operation: "Arrange".into(),
                    payload_hash,
                    response_json: serde_json::to_value(&job).unwrap_or_default(),
                    created_at: now_secs(),
                },
            );
            Ok(job)
        })?;
        self.job_owner
            .insert(job.job_id.clone(), project_id.to_string());
        Ok(job)
    }

    /// Commit completed `Arrange` job AFTER verifying `Melody::verify_unchanged` (`I-01`).
    pub fn complete_arrange_job(
        &mut self,
        job_id: &str,
        arrangement: Arrangement,
        verified_melody_notes: &[ScoreNote],
    ) -> Result<JobEvent> {
        let project_id = self.owner_of_job(job_id)?;
        if self.catalog.is_tombstoned(&project_id)? {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "project deleted; late arrangement discarded",
            ));
        }
        self.update_project(&project_id, |lp| {
            let (base_rev, request_id, state) = {
                let j = lp.jobs.get(job_id).ok_or_else(|| {
                    HumfolioError::new(
                        ErrorCode::InvalidTransition,
                        format!("unknown job '{job_id}'"),
                    )
                })?;
                if j.kind != JobKind::Arrange
                    || matches!(j.state, JobState::Succeeded | JobState::Failed)
                {
                    return Err(HumfolioError::new(
                        ErrorCode::InvalidTransition,
                        "invalid arrangement job",
                    ));
                }
                (j.base_rev, j.request_id.clone(), j.state)
            };
            if state == JobState::Cancelled {
                return Ok(Ok(JobEvent {
                    project_id: project_id.clone(),
                    job_id: job_id.to_string(),
                    request_id,
                    state: JobState::Cancelled,
                    base_rev,
                    rev: lp.project.rev,
                    error_code: None,
                    result: None,
                }));
            }
            if lp.project.rev != base_rev {
                let j = lp.job_mut(job_id)?;
                j.state = JobState::Failed;
                j.error_code = Some(ErrorCode::StaleRev);
                j.updated_at = now_secs();
                return Ok(Err(HumfolioError::stale_rev(base_rev, lp.project.rev)));
            }
            let melody = lp.melodies.get(&arrangement.melody_id).ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "arrangement melody missing")
            })?;
            // Hard invariant I-01 guard
            if let Err(err) = melody.verify_unchanged(verified_melody_notes) {
                let j = lp.job_mut(job_id)?;
                j.state = JobState::Failed;
                j.error_code = Some(ErrorCode::MelodyChanged);
                j.updated_at = now_secs();
                return Ok(Err(err));
            }

            let arr_id = arrangement.arrangement_id.clone();
            let mel_id = arrangement.melody_id.clone();
            let style = arrangement.style;
            lp.arrangements.insert(arr_id.clone(), arrangement);
            lp.project
                .selected_arrangements
                .insert(mel_id.clone(), arr_id.clone());
            lp.project.active_arrangement_id = Some(arr_id.clone());
            lp.project.rev += 1;
            lp.project.updated_at = now_secs();
            let new_rev = lp.project.rev;

            let res = serde_json::json!({
                "melodyId": mel_id,
                "arrangementId": arr_id,
                "style": style,
            });
            let j = lp.job_mut(job_id)?;
            j.state = JobState::Succeeded;
            j.progress = 1.0;
            j.result_json = Some(res.clone());
            j.updated_at = now_secs();
            Ok(Ok(JobEvent {
                project_id: project_id.clone(),
                job_id: job_id.to_string(),
                request_id,
                state: JobState::Succeeded,
                base_rev,
                rev: new_rev,
                error_code: None,
                result: Some(res),
            }))
        })?
    }

    /// `Export`: submits export job with upfront I-04 (`WavMix`) and I-05 (`WavBacking`) checks.
    #[expect(
        clippy::too_many_arguments,
        reason = "the export command mirrors the normative request fields"
    )]
    pub fn submit_export(
        &mut self,
        request_id: &str,
        project_id: &str,
        base_rev: u64,
        melody_id: &str,
        arrangement_id: Option<&str>,
        mode: PlaybackMode,
        map_id: Option<&str>,
        format: ExportFormat,
        target_path: &Path,
    ) -> Result<JobRecord> {
        self.ensure_not_tombstoned(project_id)?;
        let payload_hash =
            export_hash(melody_id, arrangement_id, mode, map_id, format, target_path);
        if let Some(cached) =
            self.check_idempotency(project_id, request_id, "Export", &payload_hash)?
        {
            let job: JobRecord = serde_json::from_value(cached).map_err(|e| {
                HumfolioError::new(
                    ErrorCode::StorageFull,
                    format!("cached export job failed: {e}"),
                )
            })?;
            return Ok(job);
        }

        let job = self.update_project(project_id, |lp| {
            ensure_state_allows(lp.project.status, &[ProjectStatus::Locked], "Export")?;
            ensure_rev(lp.project.rev, base_rev)?;
            if !lp.melodies.contains_key(melody_id) {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!("melody '{melody_id}' not found"),
                ));
            }

            // I-04: Vocal mix WAV requires FollowVocal mode + reliable BeatMap belonging to melodyId
            if format == ExportFormat::WavMix {
                if mode != PlaybackMode::FollowVocal {
                    return Err(HumfolioError::new(
                        ErrorCode::InvalidBeatMap,
                        "WavMix export requires FollowVocal mode with a reliable BeatMap",
                    ));
                }
                let bm_ok = map_id
                    .filter(|id| {
                        lp.project
                            .selected_beat_maps
                            .get(melody_id)
                            .is_some_and(|chosen| chosen == id)
                    })
                    .and_then(|id| lp.beat_maps.get(id))
                    .zip(lp.melodies.get(melody_id))
                    .is_some_and(|(bm, mel)| {
                        humfolio_core::quantize::covers_follow_vocal(
                            bm,
                            mel,
                            arrangement_id.and_then(|id| lp.arrangements.get(id)),
                        )
                    });
                if !bm_ok {
                    return Err(HumfolioError::new(
                        ErrorCode::InvalidBeatMap,
                        "WavMix disabled: missing or unreliable BeatMap",
                    ));
                }
            }
            // I-05: Backing WAV requires at least one unmuted backing track
            if matches!(
                format,
                ExportFormat::WavSong | ExportFormat::WavBacking | ExportFormat::WavMix
            ) {
                let arr_ok = arrangement_id
                    .and_then(|id| lp.arrangements.get(id))
                    .is_some_and(|a| a.melody_id == melody_id && a.has_active_backing_track());
                if !arr_ok {
                    return Err(HumfolioError::new(
                        ErrorCode::AudioAllMuted,
                        "all backing tracks are muted or empty",
                    ));
                }
            }

            let job = JobRecord {
                job_id: format!("job_{}", Uuid::new_v4().simple()),
                project_id: project_id.to_string(),
                request_id: request_id.to_string(),
                kind: JobKind::Export,
                base_rev,
                payload_hash: payload_hash.clone(),
                state: JobState::Queued,
                progress: 0.0,
                error_code: None,
                result_json: None,
                updated_at: now_secs(),
            };
            lp.jobs.insert(job.job_id.clone(), job.clone());
            lp.idempotency.insert(
                request_id.to_string(),
                IdempotencyEntry {
                    request_id: request_id.to_string(),
                    operation: "Export".into(),
                    payload_hash,
                    response_json: serde_json::to_value(&job).unwrap_or_default(),
                    created_at: now_secs(),
                },
            );
            Ok(job)
        })?;
        self.job_owner
            .insert(job.job_id.clone(), project_id.to_string());
        Ok(job)
    }

    /// Complete an `Export` job atomically (`I-07`). Discards silently if project was deleted (`T-A04`).
    pub fn complete_export_job(
        &mut self,
        job_id: &str,
        record: ExportRecord,
        output_bytes: &[u8],
    ) -> Result<JobEvent> {
        self.finish_export(job_id, record, Some(output_bytes), None)
    }

    pub fn export_staging(&self, path: &Path) -> ExportStaging {
        ExportStaging {
            path: path.to_path_buf(),
            fault: self.write_fault,
        }
    }

    pub fn complete_staged_export(
        &mut self,
        job_id: &str,
        record: ExportRecord,
        staged: StagedExport,
    ) -> Result<JobEvent> {
        self.finish_export(job_id, record, None, Some(staged))
    }

    fn finish_export(
        &mut self,
        job_id: &str,
        record: ExportRecord,
        output_bytes: Option<&[u8]>,
        staged: Option<StagedExport>,
    ) -> Result<JobEvent> {
        let project_id = self.owner_of_job(job_id)?;
        if self.catalog.is_tombstoned(&project_id)? {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "project deleted; late export discarded without resurrecting project",
            ));
        }
        let job = self.query_job(job_id)?;
        if job.kind != JobKind::Export {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "not an export job",
            ));
        }
        let lp = self.get_live_mut(&project_id)?;
        if job.state.is_terminal() {
            let committed = job.state == JobState::Succeeded;
            return Ok(JobEvent {
                project_id,
                job_id: job.job_id,
                request_id: job.request_id,
                state: job.state,
                base_rev: job.base_rev,
                rev: if committed {
                    job.base_rev + 1
                } else {
                    lp.project.rev
                },
                error_code: job.error_code,
                result: job.result_json,
            });
        }
        if job.base_rev != lp.project.rev {
            let err = HumfolioError::stale_rev(job.base_rev, lp.project.rev);
            self.fail_job(job_id, ErrorCode::StaleRev)?;
            return Err(err);
        }
        let target = PathBuf::from(&record.output_path);
        if record.project_id != project_id
            || lp.exports.contains_key(&record.export_id)
            || export_hash(
                &record.melody_id,
                record.arrangement_id.as_deref(),
                record.mode,
                record.map_id.as_deref(),
                record.format,
                &target,
            ) != job.payload_hash
        {
            return Err(HumfolioError::new(
                ErrorCode::RequestConflict,
                "export does not match its submitted request",
            ));
        }
        let artifact = match (output_bytes, staged) {
            (Some(bytes), None) => Artifact::Bytes(&target, bytes),
            (None, Some(file)) if file.0.target() == target => Artifact::Staged(file),
            _ => {
                return Err(HumfolioError::new(
                    ErrorCode::RequestConflict,
                    "staged export target changed",
                ))
            }
        };
        let outcome = self.update_with_artifact(&project_id, Some(artifact), |lp| {
            let res = serde_json::json!({
                "exportId": record.export_id,
                "outputPath": record.output_path,
            });
            lp.exports.insert(record.export_id.clone(), record);
            lp.project.rev += 1;
            lp.project.updated_at = now_secs();
            let new_rev = lp.project.rev;
            let j = lp.job_mut(job_id)?;
            j.state = JobState::Succeeded;
            j.progress = 1.0;
            j.result_json = Some(res.clone());
            j.updated_at = now_secs();
            Ok(JobEvent {
                project_id: project_id.clone(),
                job_id: job.job_id,
                request_id: job.request_id,
                state: JobState::Succeeded,
                base_rev: job.base_rev,
                rev: new_rev,
                error_code: None,
                result: Some(res),
            })
        });
        if let Err(err) = &outcome {
            self.fail_job(job_id, err.code)?;
        }
        outcome
    }

    /// `QueryJob`: inspect job state.
    pub fn query_job(&self, job_id: &str) -> Result<JobRecord> {
        let project_id = self.owner_of_job(job_id)?;
        let lp = self.live.get(&project_id).ok_or_else(|| {
            HumfolioError::new(
                ErrorCode::InvalidTransition,
                format!("project '{project_id}' not loaded"),
            )
        })?;
        lp.jobs
            .get(job_id)
            .cloned()
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "job not found"))
    }

    /// End a failed worker job without overwriting an earlier terminal decision.
    pub fn fail_job(&mut self, job_id: &str, code: ErrorCode) -> Result<JobRecord> {
        let project_id = self.owner_of_job(job_id)?;
        self.update_project(&project_id, |lp| {
            let job = lp.job_mut(job_id)?;
            if !job.state.is_terminal() {
                job.state = JobState::Failed;
                job.error_code = Some(code);
                job.updated_at = now_secs();
            }
            Ok(job.clone())
        })
    }

    /// `CancelJob`: cancels queued/running job; if already succeeded, returns existing completed result (`02 §8.4`).
    pub fn cancel_job(&mut self, job_id: &str) -> Result<JobRecord> {
        let project_id = self.owner_of_job(job_id)?;
        self.update_project(&project_id, |lp| {
            let job = lp.jobs.get_mut(job_id).ok_or_else(|| {
                HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!("unknown job '{job_id}'"),
                )
            })?;
            if job.state == JobState::Succeeded {
                // Committed before cancel arrived: return already-completed job (`02 §8.4`).
                return Ok(job.clone());
            }
            if job.state.is_cancellable() {
                job.state = JobState::Cancelled;
                job.updated_at = now_secs();
            }
            let out = job.clone();
            Ok(out)
        })
    }

    /// `SaveProject`: atomically commits project to `<data_dir>/projects/<project_id>/index.redb` (`I-07 / T-A03`).
    pub fn save_project(&mut self, project_id: &str, title: &str) -> Result<u64> {
        self.ensure_not_tombstoned(project_id)?;
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "project title must be non-empty",
            ));
        }

        self.data_dir.ensure_project_dirs(project_id)?;

        // Prepare snapshot with updated title & saved=true BEFORE touching disk
        let (was_saved, lp_session_id, snap) = {
            let lp = self.get_live_mut(project_id)?;
            ensure_state_allows(
                lp.project.status,
                &[
                    ProjectStatus::TempEmpty,
                    ProjectStatus::HasClip,
                    ProjectStatus::Drafted,
                    ProjectStatus::Locked,
                ],
                "SaveProject",
            )?;
            let mut snap = lp.to_snapshot();
            if !lp.project.saved {
                snap.idempotency = lp.idempotency.values().cloned().collect();
            }
            snap.project.title = trimmed.to_string();
            snap.project.saved = true;
            snap.project.updated_at = now_secs();
            (lp.project.saved, lp.session_id.clone(), snap)
        };
        let tmp_clips_dir = self
            .data_dir
            .tmp_session_dir(&lp_session_id)
            .join(project_id)
            .join("clips");

        // Validate the indexed set, including missing files. Never copy unrelated
        // files (including abandoned partial writes) into a permanent project.
        let saved_clips_dir = self.data_dir.project_clips_dir(project_id);
        for clip in &snap.clips {
            let file_name = format!("{}.f32.pcm", clip.clip_id);
            let source = if was_saved {
                &saved_clips_dir
            } else {
                &tmp_clips_dir
            };
            let data = fs::read(source.join(&file_name)).map_err(|e| {
                HumfolioError::new(
                    ErrorCode::StorageFull,
                    format!("cannot read project clip: {e}"),
                )
            })?;
            verify_clip_pcm(clip, &data)?;
            if !was_saved {
                atomic_write_bytes(&saved_clips_dir.join(file_name), &data, self.write_fault)?;
            }
        }

        // 2. Write manifest check file atomically (exercises fault injection cleanly while preserving old `index.redb`)
        let manifest_path = self.data_dir.project_dir(project_id).join("manifest.json");
        let manifest_bytes = serde_json::to_vec_pretty(&snap.project).map_err(|e| {
            HumfolioError::new(
                ErrorCode::StorageFull,
                format!("manifest encode failed: {e}"),
            )
        })?;
        atomic_write_bytes(&manifest_path, &manifest_bytes, self.write_fault)?;

        // 3. Commit ACID `redb` transaction + catalog entry
        write_project_snapshot(&self.data_dir.project_db_path(project_id), &snap)?;
        self.catalog.upsert_project(&snap.project)?;

        // 4. Commit in-memory state ONLY after disk + redb succeeded
        let new_rev = {
            let lp = self.get_live_mut(project_id)?;
            let new_rev = snap.project.rev;
            lp.project = snap.project;
            new_rev
        };
        if !was_saved {
            let tmp_proj = self
                .data_dir
                .tmp_session_dir(&lp_session_id)
                .join(project_id);
            if let Err(error) = fs::remove_dir_all(tmp_proj) {
                eprintln!("failed to clean uncommitted temporary project directory: {error}");
            }
        }
        Ok(new_rev)
    }

    /// `OpenProject`: restores a saved project snapshot from `redb` into live memory (`I-02`).
    pub fn open_project(&mut self, project_id: &str) -> Result<ProjectSnapshot> {
        self.ensure_not_tombstoned(project_id)?;
        let db_path = self.data_dir.project_db_path(project_id);
        let mut snap = read_project_snapshot(&db_path)?;
        // Preserve the active version of legacy projects before the first switch.
        if let (Some(mid), Some(aid)) = (
            &snap.project.active_melody_id,
            &snap.project.active_arrangement_id,
        ) {
            snap.project
                .selected_arrangements
                .insert(mid.clone(), aid.clone());
        }
        for map in &snap.beat_maps {
            if !snap.project.selected_beat_maps.contains_key(&map.melody_id) {
                let latest = snap
                    .beat_maps
                    .iter()
                    .filter(|b| b.melody_id == map.melody_id)
                    .max_by_key(|b| (b.created_at, &b.map_id));
                if let Some(latest) = latest {
                    snap.project
                        .selected_beat_maps
                        .insert(map.melody_id.clone(), latest.map_id.clone());
                }
            }
        }
        let next_ver = snap
            .melodies
            .iter()
            .map(|m| m.version_no())
            .max()
            .unwrap_or(0)
            + 1;
        let mut editors = HashMap::new();
        for d in &snap.drafts {
            editors.insert(d.draft_id.clone(), DraftEditor::new(d.clone()));
        }
        let mut jobs = HashMap::new();
        for j in &snap.jobs {
            self.job_owner
                .insert(j.job_id.clone(), project_id.to_string());
            jobs.insert(j.job_id.clone(), j.clone());
        }
        self.live.insert(
            project_id.to_string(),
            LiveProject {
                session_id: self.session_id.clone(),
                project: snap.project.clone(),
                clips: snap
                    .clips
                    .iter()
                    .map(|c| (c.clip_id.clone(), c.clone()))
                    .collect(),
                editors,
                melodies: snap
                    .melodies
                    .iter()
                    .map(|m| (m.melody_id().to_string(), m.clone()))
                    .collect(),
                beat_maps: snap
                    .beat_maps
                    .iter()
                    .map(|b| (b.map_id.clone(), b.clone()))
                    .collect(),
                arrangements: snap
                    .arrangements
                    .iter()
                    .map(|a| (a.arrangement_id.clone(), a.clone()))
                    .collect(),
                exports: snap
                    .exports
                    .iter()
                    .map(|e| (e.export_id.clone(), e.clone()))
                    .collect(),
                jobs,
                idempotency: snap
                    .idempotency
                    .iter()
                    .map(|i| (i.request_id.clone(), i.clone()))
                    .collect(),
                stale_candidates: Vec::new(),
                next_melody_version: next_ver,
            },
        );
        Ok(snap)
    }

    /// `DeleteProject`: tombstones first, cancels in-flight jobs, deletes ONLY project-owned dirs (`I-07 / T-A04`).
    pub fn delete_project(
        &mut self,
        request_id: &str,
        project_id: &str,
        confirmed: bool,
    ) -> Result<JobRecord> {
        if !confirmed {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "DeleteProject requires explicit user confirmation",
            ));
        }
        let now = now_secs();
        // 1. Write deletion tombstone FIRST so no late job can resurrect the project (`T-A04`)
        self.catalog.mark_deleting_tombstone(project_id, now)?;

        // 2. Cancel all live non-terminal jobs and mark Deleting
        let mut session_dir_to_clean: Option<PathBuf> = None;
        if let Some(lp) = self.live.get_mut(project_id) {
            lp.project.status = ProjectStatus::Deleting;
            for j in lp.jobs.values_mut() {
                if !j.state.is_terminal() {
                    j.state = JobState::Cancelled;
                    j.updated_at = now;
                }
            }
            session_dir_to_clean = Some(
                self.data_dir
                    .tmp_session_dir(&lp.session_id)
                    .join(project_id),
            );
        }

        // 3. Remove internal project directory and temp directory ONLY (never touches external paths)
        let proj_dir = self.data_dir.project_dir(project_id);
        if proj_dir.exists() {
            fs::remove_dir_all(&proj_dir).map_err(|e| {
                HumfolioError::new(
                    ErrorCode::StorageFull,
                    format!("failed removing project dir {}: {e}", proj_dir.display()),
                )
            })?;
        }
        if let Some(tmp_dir) = session_dir_to_clean {
            if tmp_dir.exists() {
                if let Err(error) = fs::remove_dir_all(&tmp_dir) {
                    eprintln!("failed to clean temporary project directory: {error}");
                }
            }
        }
        self.live.remove(project_id);

        Ok(JobRecord {
            job_id: format!("del_{}", Uuid::new_v4().simple()),
            project_id: project_id.to_string(),
            request_id: request_id.to_string(),
            kind: JobKind::Delete,
            base_rev: 0,
            payload_hash: hash_json(&serde_json::json!({ "projectId": project_id })),
            state: JobState::Succeeded,
            progress: 1.0,
            error_code: None,
            result_json: Some(serde_json::json!({ "status": "deleted" })),
            updated_at: now_secs(),
        })
    }

    pub fn list_saved_projects(&self) -> Result<Vec<Project>> {
        self.catalog.list_projects()
    }

    pub fn project_revision(&self, project_id: &str) -> Result<u64> {
        self.live
            .get(project_id)
            .map(|lp| lp.project.rev)
            .ok_or_else(|| HumfolioError::new(ErrorCode::StaleRev, "project is no longer live"))
    }

    pub fn get_live_snapshot(&self, project_id: &str) -> Result<ProjectSnapshot> {
        let lp = self.live.get(project_id).ok_or_else(|| {
            HumfolioError::new(
                ErrorCode::InvalidTransition,
                format!("project '{project_id}' not loaded"),
            )
        })?;
        Ok(lp.to_snapshot())
    }

    pub fn stale_candidates(&self, project_id: &str) -> Vec<Draft> {
        self.live
            .get(project_id)
            .map(|lp| lp.stale_candidates.clone())
            .unwrap_or_default()
    }

    /// Publish edits (including undo history and request replies) only after the
    /// authoritative project index commits. Temporary projects have no disk index.
    pub(crate) fn update_project<T>(
        &mut self,
        project_id: &str,
        change: impl FnOnce(&mut LiveProject) -> Result<T>,
    ) -> Result<T> {
        self.update_with_artifact(project_id, None, change)
    }

    fn update_with_artifact<T>(
        &mut self,
        project_id: &str,
        artifact: Option<Artifact<'_>>,
        change: impl FnOnce(&mut LiveProject) -> Result<T>,
    ) -> Result<T> {
        self.ensure_not_tombstoned(project_id)?;
        let current = self.live.get_mut(project_id).ok_or_else(|| {
            HumfolioError::new(ErrorCode::InvalidTransition, "project not loaded")
        })?;
        if !current.project.saved && artifact.is_none() {
            return change(current);
        }
        let mut staged = current.clone();
        let result = change(&mut staged)?;
        if !staged.project.saved {
            if let Some(file) = artifact {
                file.stage(self.write_fault)?
                    .commit()
                    .map_err(|e| HumfolioError::new(ErrorCode::ExportFailed, e.message))?;
            }
            *current = staged;
            return Ok(result);
        }
        let snapshot = staged.to_snapshot();
        let write_fault = self.write_fault;
        // Stage the artifact to a sibling temp file, commit the redb snapshot first,
        // and only rename over the target once the index transaction is durable.
        crate::store::write_snapshot_with_staged_artifact(
            &self.data_dir.project_db_path(project_id),
            &snapshot,
            || current.to_snapshot(),
            || artifact.map(|file| file.stage(write_fault)).transpose(),
            write_fault,
        )?;
        *current = staged;
        // The project is already durable. A stale library entry must not turn a
        // committed edit into a failed command that could be applied twice.
        if let Err(err) = self.catalog.upsert_project(&snapshot.project) {
            eprintln!("Could not refresh the saved project listing: {err}");
        }
        Ok(result)
    }

    pub(crate) fn ensure_not_tombstoned(&self, project_id: &str) -> Result<()> {
        if self.catalog.is_tombstoned(project_id)? {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                format!("project '{project_id}' has been deleted"),
            ));
        }
        Ok(())
    }

    fn check_idempotency(
        &self,
        project_id: &str,
        request_id: &str,
        operation: &str,
        payload_hash: &str,
    ) -> Result<Option<serde_json::Value>> {
        let Some(lp) = self.live.get(project_id) else {
            return Ok(None);
        };
        if let Some(entry) = lp.idempotency.get(request_id) {
            if entry.operation != operation || entry.payload_hash != payload_hash {
                return Err(HumfolioError::new(
                    ErrorCode::RequestConflict,
                    format!(
                        "idempotency conflict for ({project_id}, {request_id}): payload differs"
                    ),
                ));
            }
            return Ok(Some(entry.response_json.clone()));
        }
        Ok(None)
    }

    pub(crate) fn get_live_mut(&mut self, project_id: &str) -> Result<&mut LiveProject> {
        self.live.get_mut(project_id).ok_or_else(|| {
            HumfolioError::new(
                ErrorCode::InvalidTransition,
                format!("project '{project_id}' not loaded"),
            )
        })
    }

    fn owner_of_job(&self, job_id: &str) -> Result<String> {
        self.job_owner.get(job_id).cloned().ok_or_else(|| {
            HumfolioError::new(
                ErrorCode::InvalidTransition,
                format!("unknown job '{job_id}'"),
            )
        })
    }
}

pub(crate) fn ensure_state_allows(
    current: ProjectStatus,
    allowed: &[ProjectStatus],
    op: &str,
) -> Result<()> {
    if allowed.contains(&current) {
        Ok(())
    } else {
        Err(HumfolioError::new(
            ErrorCode::InvalidTransition,
            format!("operation '{op}' not allowed in project state {current:?}"),
        ))
    }
}

fn ensure_rev(actual: u64, expected: u64) -> Result<()> {
    if actual == expected {
        Ok(())
    } else {
        Err(HumfolioError::stale_rev(expected, actual))
    }
}

fn export_hash(
    melody_id: &str,
    arrangement_id: Option<&str>,
    mode: PlaybackMode,
    map_id: Option<&str>,
    format: ExportFormat,
    target_path: &Path,
) -> String {
    hash_json(&serde_json::json!({
        "melodyId": melody_id,
        "arrangementId": arrangement_id,
        "mode": mode,
        "mapId": map_id,
        "format": format,
        "targetPath": target_path,
    }))
}

fn verify_clip_pcm(clip: &SourceClip, pcm: &[u8]) -> Result<()> {
    clip.validate()?;
    let expected = clip.frame_count * u64::from(clip.channels) * 4;
    if pcm.len() as u64 != expected || format!("{:x}", Sha256::digest(pcm)) != clip.sha256 {
        return Err(HumfolioError::new(
            ErrorCode::StorageFull,
            "Project audio is incomplete or damaged. Save aborted.",
        ));
    }
    Ok(())
}

fn hash_json<T: Serialize>(v: &T) -> String {
    let bytes = serde_json::to_vec(v).unwrap_or_default();
    let mut h = Sha256::new();
    h.update(&bytes);
    let dig = h.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(64);
    for &b in &dig {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn validate_clip_id(clip: &SourceClip, project_id: &str) -> Result<()> {
    if clip.project_id != project_id
        || clip.clip_id.is_empty()
        || !clip
            .clip_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return Err(HumfolioError::new(
            ErrorCode::InvalidTransition,
            "invalid project clip identity",
        ));
    }
    Ok(())
}
