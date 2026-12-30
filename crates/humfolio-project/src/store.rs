#![forbid(unsafe_code)]

//! Transactional `redb` index storage for catalog and per-project state (`02 §8.1`).

use std::path::Path;

use humfolio_core::{
    Arrangement, BeatMap, Draft, ErrorCode, ExportRecord, HumfolioError, JobRecord, Melody,
    Project, Result, SourceClip,
};
use redb::{Database, ReadableTable, TableDefinition};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::layout::{StagedWrite, WriteFault};

const CATALOG_PROJECTS: TableDefinition<&str, &str> = TableDefinition::new("catalog_projects");
const CATALOG_TOMBSTONES: TableDefinition<&str, u64> = TableDefinition::new("catalog_tombstones");

const PROJECT_META: TableDefinition<&str, &str> = TableDefinition::new("project_meta");
const CLIPS: TableDefinition<&str, &str> = TableDefinition::new("clips");
const DRAFTS: TableDefinition<&str, &str> = TableDefinition::new("drafts");
const MELODIES: TableDefinition<&str, &str> = TableDefinition::new("melodies");
const BEATMAPS: TableDefinition<&str, &str> = TableDefinition::new("beatmaps");
const ARRANGEMENTS: TableDefinition<&str, &str> = TableDefinition::new("arrangements");
const EXPORTS: TableDefinition<&str, &str> = TableDefinition::new("exports");
const JOBS: TableDefinition<&str, &str> = TableDefinition::new("jobs");
const IDEMPOTENCY: TableDefinition<&str, &str> = TableDefinition::new("idempotency");

/// Cached idempotency response for `(projectId, requestId)` (`I-06`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdempotencyEntry {
    pub request_id: String,
    pub operation: String,
    pub payload_hash: String,
    pub response_json: serde_json::Value,
    pub created_at: u64,
}

/// Complete persisted project snapshot loaded from `index.redb`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSnapshot {
    pub project: Project,
    pub clips: Vec<SourceClip>,
    pub drafts: Vec<Draft>,
    pub melodies: Vec<Melody>,
    pub beat_maps: Vec<BeatMap>,
    pub arrangements: Vec<Arrangement>,
    pub exports: Vec<ExportRecord>,
    pub jobs: Vec<JobRecord>,
    pub idempotency: Vec<IdempotencyEntry>,
}

impl ProjectSnapshot {
    /// Both preview and export use the exact same selection, including after restart.
    pub fn active_beat_map(&self) -> Option<&BeatMap> {
        let mid = self.project.active_melody_id.as_deref()?;
        let id = self.project.selected_beat_maps.get(mid)?;
        let mel = self.melodies.iter().find(|m| m.melody_id() == mid)?;
        let arr = self
            .project
            .active_arrangement_id
            .as_ref()
            .and_then(|aid| self.arrangements.iter().find(|a| &a.arrangement_id == aid));
        self.beat_maps
            .iter()
            .find(|b| &b.map_id == id && humfolio_core::quantize::covers_follow_vocal(b, mel, arr))
    }
}

/// Catalog `redb` handle tracking saved projects and deletion tombstones (`I-07`).
#[derive(Debug)]
pub struct CatalogDb {
    db: Database,
}

impl CatalogDb {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Database::create(path).map_err(map_redb_err)?;
        let tx = db.begin_write().map_err(map_redb_err)?;
        {
            let _ = tx.open_table(CATALOG_PROJECTS).map_err(map_redb_err)?;
            let _ = tx.open_table(CATALOG_TOMBSTONES).map_err(map_redb_err)?;
        }
        tx.commit().map_err(map_redb_err)?;
        Ok(Self { db })
    }

    pub fn upsert_project(&self, project: &Project) -> Result<()> {
        let json = serde_json::to_string(project).map_err(map_serde_err)?;
        let tx = self.db.begin_write().map_err(map_redb_err)?;
        {
            let tombs = tx.open_table(CATALOG_TOMBSTONES).map_err(map_redb_err)?;
            if tombs
                .get(project.project_id.as_str())
                .map_err(map_redb_err)?
                .is_some()
            {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!(
                        "project '{}' is deleted/deleting and cannot be resurrected",
                        project.project_id
                    ),
                ));
            }
            let mut tbl = tx.open_table(CATALOG_PROJECTS).map_err(map_redb_err)?;
            tbl.insert(project.project_id.as_str(), json.as_str())
                .map_err(map_redb_err)?;
        }
        tx.commit().map_err(map_redb_err)?;
        Ok(())
    }

    pub fn mark_deleting_tombstone(&self, project_id: &str, ts: u64) -> Result<()> {
        let tx = self.db.begin_write().map_err(map_redb_err)?;
        {
            let mut tombs = tx.open_table(CATALOG_TOMBSTONES).map_err(map_redb_err)?;
            tombs.insert(project_id, ts).map_err(map_redb_err)?;
            let mut tbl = tx.open_table(CATALOG_PROJECTS).map_err(map_redb_err)?;
            tbl.remove(project_id).map_err(map_redb_err)?;
        }
        tx.commit().map_err(map_redb_err)?;
        Ok(())
    }

    pub fn is_tombstoned(&self, project_id: &str) -> Result<bool> {
        let rx = self.db.begin_read().map_err(map_redb_err)?;
        let tbl = rx.open_table(CATALOG_TOMBSTONES).map_err(map_redb_err)?;
        Ok(tbl.get(project_id).map_err(map_redb_err)?.is_some())
    }

    pub fn list_projects(&self) -> Result<Vec<Project>> {
        let rx = self.db.begin_read().map_err(map_redb_err)?;
        let tbl = rx.open_table(CATALOG_PROJECTS).map_err(map_redb_err)?;
        let mut out: Vec<Project> = Vec::new();
        for item in tbl.iter().map_err(map_redb_err)? {
            let (_, v) = item.map_err(map_redb_err)?;
            out.push(serde_json::from_str(v.value()).map_err(map_serde_err)?);
        }
        out.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
        Ok(out)
    }
}

/// Commit a full `ProjectSnapshot` atomically into `<project_id>/index.redb` (`I-07`).
pub fn write_project_snapshot(db_path: &Path, snap: &ProjectSnapshot) -> Result<()> {
    write_snapshot_with_staged_artifact(
        db_path,
        snap,
        || snap.clone(),
        || Ok(None),
        WriteFault::None,
    )
}

pub(crate) fn write_snapshot_with_staged_artifact(
    db_path: &Path,
    snap: &ProjectSnapshot,
    rollback_snap: impl FnOnce() -> ProjectSnapshot,
    stage: impl FnOnce() -> Result<Option<StagedWrite>>,
    fault: WriteFault,
) -> Result<()> {
    write_snapshot_two_phase(
        db_path,
        snap,
        rollback_snap,
        stage,
        |artifact| {
            artifact
                .commit()
                .map_err(|e| HumfolioError::new(ErrorCode::ExportFailed, e.message))
        },
        StagedWrite::abort,
        fault,
    )
}

fn write_snapshot_two_phase<A>(
    db_path: &Path,
    snap: &ProjectSnapshot,
    rollback_snap: impl FnOnce() -> ProjectSnapshot,
    stage: impl FnOnce() -> Result<Option<A>>,
    publish: impl FnOnce(A) -> Result<()>,
    abort: impl FnOnce(A) -> String,
    fault: WriteFault,
) -> Result<()> {
    let db = Database::create(db_path).map_err(map_redb_err)?;
    let tx = db.begin_write().map_err(map_redb_err)?;
    populate_snapshot_tables(&tx, snap)?;
    let staged = stage()?;
    let commit_result = if fault == WriteFault::SimulateIndexCommitFailure {
        drop(tx);
        Err(HumfolioError::new(
            ErrorCode::StorageFull,
            "simulated redb index commit failure",
        ))
    } else {
        tx.commit().map_err(map_redb_err)
    };
    if let Err(err) = commit_result {
        let cleanup = staged.map_or_else(String::new, abort);
        return Err(HumfolioError::new(
            err.code,
            format!("{}{cleanup}", err.message),
        ));
    }
    if let Some(artifact) = staged {
        if let Err(err) = publish(artifact) {
            let previous = rollback_snap();
            let rollback_note = match write_snapshot_to_db(&db, &previous) {
                Ok(()) => String::new(),
                Err(rb_err) => format!("; index rollback failed: {rb_err}"),
            };
            return Err(HumfolioError::new(
                err.code,
                format!("{}{rollback_note}", err.message),
            ));
        }
    }
    Ok(())
}

fn write_snapshot_to_db(db: &Database, snap: &ProjectSnapshot) -> Result<()> {
    let tx = db.begin_write().map_err(map_redb_err)?;
    populate_snapshot_tables(&tx, snap)?;
    tx.commit().map_err(map_redb_err)?;
    Ok(())
}

fn populate_snapshot_tables(tx: &redb::WriteTransaction, snap: &ProjectSnapshot) -> Result<()> {
    let mut meta = tx.open_table(PROJECT_META).map_err(map_redb_err)?;
    meta.insert(
        "project",
        serde_json::to_string(&snap.project)
            .map_err(map_serde_err)?
            .as_str(),
    )
    .map_err(map_redb_err)?;

    replace_table(tx, CLIPS, &snap.clips, |x| &x.clip_id)?;
    replace_table(tx, DRAFTS, &snap.drafts, |x| &x.draft_id)?;
    replace_table(tx, MELODIES, &snap.melodies, |x| x.melody_id())?;
    replace_table(tx, BEATMAPS, &snap.beat_maps, |x| &x.map_id)?;
    replace_table(tx, ARRANGEMENTS, &snap.arrangements, |x| &x.arrangement_id)?;
    replace_table(tx, EXPORTS, &snap.exports, |x| &x.export_id)?;
    replace_table(tx, JOBS, &snap.jobs, |x| &x.job_id)?;
    replace_table(tx, IDEMPOTENCY, &snap.idempotency, |x| &x.request_id)?;
    Ok(())
}

/// Read a full `ProjectSnapshot` from `<project_id>/index.redb`.
pub fn read_project_snapshot(db_path: &Path) -> Result<ProjectSnapshot> {
    let db = Database::open(db_path).map_err(map_redb_err)?;
    let rx = db.begin_read().map_err(map_redb_err)?;
    let meta = rx.open_table(PROJECT_META).map_err(map_redb_err)?;
    let proj_raw = meta
        .get("project")
        .map_err(map_redb_err)?
        .ok_or_else(|| HumfolioError::new(ErrorCode::StorageFull, "missing project metadata"))?;
    let project: Project = serde_json::from_str(proj_raw.value()).map_err(map_serde_err)?;

    let mut drafts: Vec<Draft> = read_table(&rx, DRAFTS)?;
    drafts.sort_by(|a, b| a.draft_id.cmp(&b.draft_id));
    let mut melodies: Vec<Melody> = read_table(&rx, MELODIES)?;
    melodies.sort_by_key(Melody::version_no);

    Ok(ProjectSnapshot {
        project,
        clips: read_table(&rx, CLIPS)?,
        drafts,
        melodies,
        beat_maps: read_table(&rx, BEATMAPS)?,
        arrangements: read_table(&rx, ARRANGEMENTS)?,
        exports: read_table(&rx, EXPORTS)?,
        jobs: read_table(&rx, JOBS)?,
        idempotency: read_table(&rx, IDEMPOTENCY)?,
    })
}

fn replace_table<T: Serialize>(
    tx: &redb::WriteTransaction,
    def: TableDefinition<&str, &str>,
    items: &[T],
    key_fn: impl Fn(&T) -> &str,
) -> Result<()> {
    let mut tbl = tx.open_table(def).map_err(map_redb_err)?;
    let existing: Vec<String> = tbl
        .iter()
        .map_err(map_redb_err)?
        .map(|r| r.map(|(k, _)| k.value().to_string()).map_err(map_redb_err))
        .collect::<Result<_>>()?;
    for k in existing {
        tbl.remove(k.as_str()).map_err(map_redb_err)?;
    }
    for item in items {
        let json = serde_json::to_string(item).map_err(map_serde_err)?;
        tbl.insert(key_fn(item), json.as_str())
            .map_err(map_redb_err)?;
    }
    Ok(())
}

fn read_table<T: DeserializeOwned>(
    rx: &redb::ReadTransaction,
    def: TableDefinition<&str, &str>,
) -> Result<Vec<T>> {
    let tbl = rx.open_table(def).map_err(map_redb_err)?;
    let mut out = Vec::new();
    for item in tbl.iter().map_err(map_redb_err)? {
        let (_, v) = item.map_err(map_redb_err)?;
        out.push(serde_json::from_str(v.value()).map_err(map_serde_err)?);
    }
    Ok(out)
}

fn map_redb_err(e: impl std::fmt::Display) -> HumfolioError {
    HumfolioError::new(ErrorCode::StorageFull, format!("redb storage error: {e}"))
}

fn map_serde_err(e: impl std::fmt::Display) -> HumfolioError {
    HumfolioError::new(
        ErrorCode::StorageFull,
        format!("index serialization error: {e}"),
    )
}

#[cfg(test)]
mod tests {
    use std::fs;

    use humfolio_core::{ErrorCode, HumfolioError, Project, ProjectStatus};
    use tempfile::TempDir;

    use super::{
        read_project_snapshot, write_project_snapshot, write_snapshot_two_phase,
        write_snapshot_with_staged_artifact, ProjectSnapshot,
    };
    use crate::layout::{StagedWrite, WriteFault};

    fn empty_snapshot(rev: u64, title: &str) -> ProjectSnapshot {
        ProjectSnapshot {
            project: Project {
                project_id: "p1".into(),
                title: title.into(),
                status: ProjectStatus::Locked,
                rev,
                saved: true,
                active_clip_id: None,
                active_draft_id: None,
                active_melody_id: None,
                active_arrangement_id: None,
                selected_arrangements: Default::default(),
                selected_beat_maps: Default::default(),
                created_at: 1,
                updated_at: rev,
            },
            clips: Vec::new(),
            drafts: Vec::new(),
            melodies: Vec::new(),
            beat_maps: Vec::new(),
            arrangements: Vec::new(),
            exports: Vec::new(),
            jobs: Vec::new(),
            idempotency: Vec::new(),
        }
    }

    #[test]
    fn commit_failure_leaves_existing_target_intact_and_cleans_temp() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("index.redb");
        let export_dir = tmp.path().join("exports");
        fs::create_dir_all(&export_dir).unwrap();
        let target = export_dir.join("song.wav");
        fs::write(&target, b"old-content").unwrap();

        let prev = empty_snapshot(1, "v1");
        let next = empty_snapshot(2, "v2");
        write_project_snapshot(&db_path, &prev).unwrap();

        let err = write_snapshot_with_staged_artifact(
            &db_path,
            &next,
            || prev.clone(),
            || {
                Ok(Some(StagedWrite::stage(
                    &target,
                    b"new-content",
                    WriteFault::None,
                )?))
            },
            WriteFault::SimulateIndexCommitFailure,
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::StorageFull);
        assert_eq!(fs::read(&target).unwrap(), b"old-content");
        assert_eq!(read_project_snapshot(&db_path).unwrap().project.rev, 1);

        let entries: Vec<_> = fs::read_dir(&export_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["song.wav"]);
    }

    #[test]
    fn post_commit_publish_failure_rolls_back_index_and_keeps_target() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("index.redb");
        let target = tmp.path().join("song.wav");
        fs::write(&target, b"old-content").unwrap();

        let prev = empty_snapshot(1, "v1");
        let next = empty_snapshot(2, "v2");
        write_project_snapshot(&db_path, &prev).unwrap();

        let err = write_snapshot_two_phase(
            &db_path,
            &next,
            || prev.clone(),
            || {
                Ok(Some(StagedWrite::stage(
                    &target,
                    b"new-content",
                    WriteFault::None,
                )?))
            },
            |artifact| {
                let _cleanup = artifact.abort();
                Err(HumfolioError::new(
                    ErrorCode::ExportFailed,
                    "simulated rename failure after commit",
                ))
            },
            StagedWrite::abort,
            WriteFault::None,
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::ExportFailed);
        assert_eq!(fs::read(&target).unwrap(), b"old-content");
        assert_eq!(read_project_snapshot(&db_path).unwrap().project.rev, 1);
    }
}
