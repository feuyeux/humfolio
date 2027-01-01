#![forbid(unsafe_code)]

//! Disk layout, atomic same-volume `.tmp + fsync + rename`, and startup orphan sweeping (`02 §8.1 / I-07`).

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use directories::BaseDirs;
use humfolio_core::{ErrorCode, HumfolioError, Result, UiPreferences};
use uuid::Uuid;

/// Test fault-injection switch for verifying atomic write rollback (`T-A03`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum WriteFault {
    #[default]
    None,
    /// Simulate disk-full / ENOSPC midway through writing the `.tmp` file.
    SimulateDiskFull,
    /// Simulate crash after writing `.tmp` but before atomic rename.
    SimulateCrashBeforeRename,
    /// Simulate an I/O error when committing the `redb` project index transaction.
    SimulateIndexCommitFailure,
}

/// Canonical OS `<data_dir>` layout (`02 §1.2 D1 / §8.1`).
#[derive(Clone, Debug)]
pub struct DataDir {
    root: PathBuf,
}

impl DataDir {
    /// Resolve default OS data directory (`~/Library/Application Support/humfolio`,
    /// `%LOCALAPPDATA%\humfolio`, or `$XDG_DATA_HOME/humfolio`).
    pub fn default_os() -> Result<Self> {
        let base = BaseDirs::new().ok_or_else(|| {
            HumfolioError::new(
                ErrorCode::StorageFull,
                "unable to resolve OS user data directory",
            )
        })?;
        let root = base.data_local_dir().join("humfolio");
        Self::at(root)
    }

    /// Initialize a `DataDir` at an explicit root path (ideal for isolated tests).
    pub fn at(root: PathBuf) -> Result<Self> {
        let dd = Self { root };
        dd.ensure_base_dirs()?;
        Ok(dd)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn ui_preferences_path(&self) -> PathBuf {
        self.root.join("ui-preferences.json")
    }

    pub fn tmp_sessions_dir(&self) -> PathBuf {
        self.root.join("tmp-sessions")
    }

    pub fn tmp_session_dir(&self, session_id: &str) -> PathBuf {
        self.tmp_sessions_dir().join(session_id)
    }

    pub fn projects_dir(&self) -> PathBuf {
        self.root.join("projects")
    }

    pub fn catalog_db_path(&self) -> PathBuf {
        self.projects_dir().join("catalog.redb")
    }

    pub fn project_dir(&self, project_id: &str) -> PathBuf {
        self.projects_dir().join(project_id)
    }

    pub fn project_db_path(&self, project_id: &str) -> PathBuf {
        self.project_dir(project_id).join("index.redb")
    }

    pub fn project_clips_dir(&self, project_id: &str) -> PathBuf {
        self.project_dir(project_id).join("clips")
    }

    pub fn project_cache_dir(&self, project_id: &str) -> PathBuf {
        self.project_dir(project_id).join("cache").join("analysis")
    }

    pub fn project_renders_dir(&self, project_id: &str) -> PathBuf {
        self.project_dir(project_id).join("renders")
    }

    pub fn ensure_base_dirs(&self) -> Result<()> {
        for dir in [&self.root, &self.tmp_sessions_dir(), &self.projects_dir()] {
            fs::create_dir_all(dir).map_err(|e| {
                HumfolioError::new(
                    ErrorCode::StorageFull,
                    format!("failed to create dir {}: {e}", dir.display()),
                )
            })?;
        }
        Ok(())
    }

    pub fn ensure_project_dirs(&self, project_id: &str) -> Result<()> {
        for dir in [
            self.project_dir(project_id),
            self.project_clips_dir(project_id),
            self.project_cache_dir(project_id),
            self.project_renders_dir(project_id),
        ] {
            fs::create_dir_all(&dir).map_err(|e| {
                HumfolioError::new(
                    ErrorCode::StorageFull,
                    format!("failed to create project dir {}: {e}", dir.display()),
                )
            })?;
        }
        Ok(())
    }

    /// Startup sweep: removes stale temp sessions (from crashed runs) and orphaned `.tmp` files (`I-07 / T-A03 / T-A05`).
    pub fn startup_sweep(&self, active_session_id: Option<&str>) -> Result<SweepReport> {
        let mut report = SweepReport::default();

        // 1. Clean crashed temporary sessions
        if let Ok(entries) = fs::read_dir(self.tmp_sessions_dir()) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if active_session_id.is_some_and(|keep| name.to_string_lossy() == keep) {
                    continue;
                }
                let path = entry.path();
                if path.is_dir() {
                    if fs::remove_dir_all(&path).is_ok() {
                        report.removed_temp_sessions += 1;
                    }
                } else if fs::remove_file(&path).is_ok() {
                    report.removed_orphan_tmps += 1;
                }
            }
        }

        // 2. Recursively sweep `.tmp` artifacts inside `projects/`
        sweep_tmps_in_tree(&self.projects_dir(), &mut report.removed_orphan_tmps);
        Ok(report)
    }

    /// Load device-local `UiPreferences`, falling back cleanly on corrupt/missing file (`I-08`).
    pub fn load_ui_preferences(&self) -> UiPreferences {
        match fs::read_to_string(self.ui_preferences_path()) {
            Ok(raw) => UiPreferences::from_json_lossy(&raw),
            Err(_) => UiPreferences::default(),
        }
    }

    /// Persist device-local `UiPreferences` atomically (never touches any project `rev`).
    pub fn save_ui_preferences(&self, prefs: &UiPreferences) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(prefs).map_err(|e| {
            HumfolioError::new(
                ErrorCode::StorageFull,
                format!("serialize prefs failed: {e}"),
            )
        })?;
        atomic_write_bytes(&self.ui_preferences_path(), &bytes, WriteFault::None)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SweepReport {
    pub removed_temp_sessions: usize,
    pub removed_orphan_tmps: usize,
}

fn sweep_tmps_in_tree(dir: &Path, removed: &mut usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            sweep_tmps_in_tree(&path, removed);
        } else if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if (name.ends_with(".tmp") || name.contains(".tmp.")) && fs::remove_file(&path).is_ok()
            {
                *removed += 1;
            }
        }
    }
}

/// Staged same-volume atomic write: temp file is written, fsynced, and size-verified
/// before rename so callers can commit metadata (e.g. `redb`) prior to publishing.
#[derive(Debug)]
pub(crate) struct StagedWrite {
    tmp_path: PathBuf,
    target: PathBuf,
    armed: bool,
}

impl StagedWrite {
    pub(crate) fn target(&self) -> &Path {
        &self.target
    }
    pub(crate) fn temporary_path(&self) -> &Path {
        &self.tmp_path
    }

    pub(crate) fn stage(target: &Path, bytes: &[u8], fault: WriteFault) -> Result<Self> {
        let parent = target.parent().ok_or_else(|| {
            HumfolioError::new(
                ErrorCode::StorageFull,
                "target path has no parent directory",
            )
        })?;
        fs::create_dir_all(parent).map_err(|e| {
            HumfolioError::new(
                ErrorCode::StorageFull,
                format!("cannot create parent dir {}: {e}", parent.display()),
            )
        })?;
        if fs::symlink_metadata(target).is_ok_and(|meta| meta.is_dir()) {
            return Err(HumfolioError::new(
                ErrorCode::StorageFull,
                format!("cannot replace directory {}", target.display()),
            ));
        }
        let file_name = target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("artifact");
        let tmp_path = parent.join(format!(".{file_name}.tmp.{}", Uuid::new_v4().simple()));

        let mut file: File = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp_path)
            .map_err(|e| {
                HumfolioError::new(
                    ErrorCode::StorageFull,
                    format!("cannot create temp file {}: {e}", tmp_path.display()),
                )
            })?;

        if fault == WriteFault::SimulateDiskFull {
            let partial_len = bytes.len() / 2;
            let partial_result = file
                .write_all(&bytes[..partial_len])
                .and_then(|_| file.flush());
            drop(file);
            if let Err(error) = partial_result {
                return Err(HumfolioError::new(
                    ErrorCode::StorageFull,
                    format!("simulated disk full could not write partial temp file: {error}"),
                ));
            }
            // Simulate interrupted write leaving partial orphan `.tmp` on disk; target remains untouched.
            return Err(HumfolioError::new(
                ErrorCode::StorageFull,
                "simulated disk full during atomic temp write",
            ));
        }

        if let Err(e) = file.write_all(bytes).and_then(|_| file.sync_all()) {
            drop(file);
            let cleanup = cleanup_temp_file(&tmp_path);
            return Err(HumfolioError::new(
                ErrorCode::StorageFull,
                format!(
                    "write/fsync failed for {}: {e}{cleanup}",
                    tmp_path.display()
                ),
            ));
        }
        drop(file);

        let meta_len = fs::metadata(&tmp_path).map(|m| m.len()).unwrap_or(0);
        if meta_len != bytes.len() as u64 {
            let cleanup = cleanup_temp_file(&tmp_path);
            return Err(HumfolioError::new(
                ErrorCode::StorageFull,
                format!(
                    "written length mismatch: expected {}, got {meta_len}{cleanup}",
                    bytes.len()
                ),
            ));
        }

        if fault == WriteFault::SimulateCrashBeforeRename {
            return Err(HumfolioError::new(
                ErrorCode::StorageFull,
                "simulated power loss before atomic rename",
            ));
        }

        Ok(Self {
            tmp_path,
            target: target.to_path_buf(),
            armed: true,
        })
    }

    pub(crate) fn commit(mut self) -> Result<()> {
        self.armed = false;
        fs::rename(&self.tmp_path, &self.target).map_err(|e| {
            let cleanup = cleanup_temp_file(&self.tmp_path);
            HumfolioError::new(
                ErrorCode::StorageFull,
                format!(
                    "atomic rename failed to {}: {e}{cleanup}",
                    self.target.display()
                ),
            )
        })
    }

    pub(crate) fn abort(mut self) -> String {
        self.armed = false;
        cleanup_temp_file(&self.tmp_path)
    }
}

impl Drop for StagedWrite {
    fn drop(&mut self) {
        if self.armed {
            let cleanup = cleanup_temp_file(&self.tmp_path);
            if !cleanup.is_empty() {
                eprintln!("staged write cleanup notice{cleanup}");
            }
        }
    }
}

/// Same-volume atomic write: write sibling `.tmp` -> `sync_all()` -> verify length -> `rename` (`I-07`).
///
/// On `SimulateDiskFull`, writes a partial `.tmp` and returns `STORAGE_FULL` without touching `target`.
/// On `SimulateCrashBeforeRename`, leaves `.tmp` intact and returns `STORAGE_FULL` so startup sweep can be tested.
pub fn atomic_write_bytes(target: &Path, bytes: &[u8], fault: WriteFault) -> Result<()> {
    StagedWrite::stage(target, bytes, fault)?.commit()
}

/// Best-effort removal of a temporary write artifact; any failure is folded into the
/// primary error message by the caller instead of being silently discarded.
fn cleanup_temp_file(path: &Path) -> String {
    match fs::remove_file(path) {
        Ok(()) => String::new(),
        Err(error) => format!(
            "; temporary file cleanup failed for {}: {error}",
            path.display()
        ),
    }
}
