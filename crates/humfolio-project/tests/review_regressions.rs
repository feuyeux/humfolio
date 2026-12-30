//! Regression tests for the project service, using isolated data directories.
#![forbid(unsafe_code)]
mod common;
use common::{sample_arrangement, sample_clip, sample_draft, sample_pcm};
use humfolio_core::{EditOp, ExportFormat, ExportRecord, PlaybackMode, Result, Style};
use humfolio_project::{ArrangeRequest, DataDir, ProjectService, WriteFault};
use std::fs;
use tempfile::TempDir;

fn project_with_clip(tmp: &TempDir) -> Result<(DataDir, ProjectService, String)> {
    let dd = DataDir::at(tmp.path().into())?;
    let (mut svc, _) = ProjectService::open(dd.clone())?;
    let p = svc.create_project("create", None)?;
    svc.commit_clip(
        "clip",
        &p.project_id,
        p.rev,
        sample_clip(&p.project_id),
        sample_pcm(),
    )?;
    Ok((dd, svc, p.project_id))
}

fn create_draft(svc: &mut ProjectService, id: &str) -> Result<()> {
    let job = svc.submit_analyze("analyze", id, 2, "c1", None, None)?;
    svc.mark_job_running(&job.job_id, 0.2)?;
    svc.complete_analyze_job(&job.job_id, sample_draft(id, "d1", 60))?;
    Ok(())
}

#[test]
fn second_launch_preserves_the_first_sessions_recording() {
    let tmp = TempDir::new().unwrap();
    let (dd, mut svc, id) = project_with_clip(&tmp).unwrap();
    let original = dd
        .tmp_session_dir(svc.session_id())
        .join(&id)
        .join("clips/c1.f32.pcm");
    let expected = fs::read(&original).unwrap();
    let second = ProjectService::open(dd.clone());
    let still_present = original.exists();
    assert!(second.is_err());
    drop(second);
    let saved = svc.save_project(&id, "First session");
    let dest = dd.project_clips_dir(&id).join("c1.f32.pcm");
    assert!(
        still_present,
        "second launch removed live PCM; save returned {saved:?}, saved file exists = {}",
        dest.exists()
    );
    saved.unwrap();
    assert_eq!(fs::read(dest).unwrap(), expected);
}

#[test]
fn first_save_keeps_request_identity_across_restart() {
    let tmp = TempDir::new().unwrap();
    let (dd, mut svc, id) = project_with_clip(&tmp).unwrap();
    let job = svc
        .submit_analyze("analyze", &id, 2, "c1", None, None)
        .unwrap();
    svc.save_project(&id, "First save").unwrap();
    drop(svc);
    let (mut svc, _) = ProjectService::open(dd).unwrap();
    svc.open_project(&id).unwrap();
    let retry = svc
        .submit_analyze("analyze", &id, 2, "c1", None, None)
        .unwrap();
    assert_eq!(job.job_id, retry.job_id);
    assert_eq!(svc.get_live_snapshot(&id).unwrap().jobs.len(), 1);
}

#[test]
fn successful_edit_retry_survives_reopening() {
    let tmp = TempDir::new().unwrap();
    let (dd, mut svc, id) = project_with_clip(&tmp).unwrap();
    create_draft(&mut svc, &id).unwrap();
    let rev = svc.save_project(&id, "Edited").unwrap();
    // Hold the project index open so the first write fails, then allow a retry.
    let hold = redb::Database::open(dd.project_db_path(&id)).unwrap();
    let op = EditOp::ShiftPitch {
        event_id: "n1".into(),
        semitones: 1,
    };
    svc.apply_edits("edit", &id, rev, "d1", op.clone())
        .unwrap_err();
    drop(hold);
    let (_, new_rev) = svc.apply_edits("edit", &id, rev, "d1", op).unwrap();
    assert_eq!(
        svc.get_live_snapshot(&id).unwrap().drafts[0].notes[0].pitch,
        61
    );
    let disk = svc.open_project(&id).unwrap();
    assert_eq!(disk.drafts[0].notes[0].pitch, 61);
    assert_eq!(disk.project.rev, new_rev);
}

#[test]
fn duplicate_completion_cannot_replace_an_export() {
    let tmp = TempDir::new().unwrap();
    let (_dd, mut svc, id) = project_with_clip(&tmp).unwrap();
    create_draft(&mut svc, &id).unwrap();
    let (mel, rev) = svc.lock_melody("lock", &id, 3, "d1").unwrap();
    let job = svc
        .submit_arrange(
            &id,
            ArrangeRequest {
                request_id: "arrange".into(),
                base_rev: rev,
                melody_id: mel.melody_id().into(),
                style: Style::LightPop,
                seed: 41,
                fixed_bars: vec![],
                target_bars: vec![],
                parent_arrangement_id: None,
            },
        )
        .unwrap();
    let arr = svc
        .complete_arrange_job(
            &job.job_id,
            sample_arrangement(&id, mel.melody_id()),
            mel.notes(),
        )
        .unwrap();
    let path = tmp.path().join("export.wav");
    let job = svc
        .submit_export(
            "export",
            &id,
            arr.rev,
            mel.melody_id(),
            Some("a1"),
            PlaybackMode::SteadyTempo,
            None,
            ExportFormat::WavBacking,
            &path,
        )
        .unwrap();
    let record = ExportRecord {
        export_id: "e1".into(),
        project_id: id.clone(),
        melody_id: mel.melody_id().into(),
        arrangement_id: Some("a1".into()),
        mode: PlaybackMode::SteadyTempo,
        map_id: None,
        format: ExportFormat::WavBacking,
        output_path: path.to_string_lossy().into(),
        created_at: 123,
    };
    let mut redirected = record.clone();
    let other_path = tmp.path().join("other.wav");
    redirected.output_path = other_path.to_string_lossy().into_owned();
    assert_eq!(
        svc.complete_export_job(&job.job_id, redirected, b"unexpected")
            .unwrap_err()
            .code,
        humfolio_core::ErrorCode::RequestConflict
    );
    assert!(!other_path.exists());
    let first = svc
        .complete_export_job(&job.job_id, record.clone(), b"original")
        .unwrap();
    let duplicate = svc.complete_export_job(&job.job_id, record, b"replacement");
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        "original",
        "duplicate result was {duplicate:?}"
    );
    assert_eq!(svc.get_live_snapshot(&id).unwrap().project.rev, first.rev);
    assert_eq!(duplicate.unwrap(), first);
}

#[test]
fn incomplete_or_changed_clip_prevents_first_save() {
    let tmp = TempDir::new().unwrap();
    let (dd, mut svc, id) = project_with_clip(&tmp).unwrap();
    let clip = dd
        .tmp_session_dir(svc.session_id())
        .join(&id)
        .join("clips/c1.f32.pcm");
    let original = fs::read(&clip).unwrap();
    fs::remove_file(&clip).unwrap();
    assert!(svc.save_project(&id, "Missing").is_err());
    fs::write(&clip, &original[..128]).unwrap();
    assert!(svc.save_project(&id, "Short").is_err());
    let mut corrupt = original.clone();
    corrupt[0] ^= 1;
    fs::write(&clip, &corrupt).unwrap();
    assert!(svc.save_project(&id, "Corrupt").is_err());
    assert!(svc.list_saved_projects().unwrap().is_empty());
    assert!(!svc.get_live_snapshot(&id).unwrap().project.saved);
    fs::write(&clip, original).unwrap();
    svc.save_project(&id, "Restored").unwrap();
}

#[test]
fn stale_export_never_touches_the_existing_file() {
    let tmp = TempDir::new().unwrap();
    let (_dd, mut svc, id) = project_with_clip(&tmp).unwrap();
    create_draft(&mut svc, &id).unwrap();
    let (mel, rev) = svc.lock_melody("lock", &id, 3, "d1").unwrap();
    let path = tmp.path().join("score.pdf");
    fs::write(&path, b"previous").unwrap();
    let job = svc
        .submit_export(
            "export",
            &id,
            rev,
            mel.melody_id(),
            None,
            PlaybackMode::SteadyTempo,
            None,
            ExportFormat::Pdf,
            &path,
        )
        .unwrap();
    svc.fork_draft("fork", &id, rev, mel.melody_id()).unwrap();
    let record = ExportRecord {
        export_id: "e2".into(),
        project_id: id.clone(),
        melody_id: mel.melody_id().into(),
        arrangement_id: None,
        mode: PlaybackMode::SteadyTempo,
        map_id: None,
        format: ExportFormat::Pdf,
        output_path: path.to_string_lossy().into(),
        created_at: 123,
    };
    let error = svc
        .complete_export_job(&job.job_id, record, b"late")
        .unwrap_err();
    assert_eq!(error.code, humfolio_core::ErrorCode::StaleRev);
    assert_eq!(fs::read(&path).unwrap(), b"previous");
    assert_eq!(
        svc.query_job(&job.job_id).unwrap().state,
        humfolio_core::JobState::Failed
    );
}

#[test]
fn failed_index_commit_preserves_existing_export_file() {
    let tmp = TempDir::new().unwrap();
    let (_dd, mut svc, id) = project_with_clip(&tmp).unwrap();
    create_draft(&mut svc, &id).unwrap();
    let (mel, rev) = svc.lock_melody("lock", &id, 3, "d1").unwrap();
    let saved_rev = svc.save_project(&id, "Export Atomicity").unwrap();
    assert_eq!(saved_rev, rev);

    let export_dir = tmp.path().join("exports");
    fs::create_dir_all(&export_dir).unwrap();
    let path = export_dir.join("score.pdf");
    fs::write(&path, b"previous-export").unwrap();

    let job = svc
        .submit_export(
            "export",
            &id,
            saved_rev,
            mel.melody_id(),
            None,
            PlaybackMode::SteadyTempo,
            None,
            ExportFormat::Pdf,
            &path,
        )
        .unwrap();
    let record = ExportRecord {
        export_id: "e_commit_fail".into(),
        project_id: id.clone(),
        melody_id: mel.melody_id().into(),
        arrangement_id: None,
        mode: PlaybackMode::SteadyTempo,
        map_id: None,
        format: ExportFormat::Pdf,
        output_path: path.to_string_lossy().into(),
        created_at: 456,
    };

    svc.set_write_fault(WriteFault::SimulateIndexCommitFailure);
    let err = svc
        .complete_export_job(&job.job_id, record.clone(), b"new-export")
        .unwrap_err();
    assert_eq!(err.code, humfolio_core::ErrorCode::StorageFull);
    assert_eq!(fs::read(&path).unwrap(), b"previous-export");

    let entries: Vec<_> = fs::read_dir(&export_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["score.pdf"]);

    let live = svc.get_live_snapshot(&id).unwrap();
    assert_eq!(live.project.rev, saved_rev);
    assert!(live.exports.is_empty());

    svc.set_write_fault(WriteFault::None);
    let disk = svc.open_project(&id).unwrap();
    assert_eq!(disk.project.rev, saved_rev);
    assert!(disk.exports.is_empty());

    let completed = svc
        .complete_export_job(&job.job_id, record, b"new-export")
        .unwrap();
    assert_eq!(completed.rev, saved_rev + 1);
    assert_eq!(fs::read(&path).unwrap(), b"new-export");
}

#[test]
fn export_to_directory_target_keeps_index_clean_and_marks_job_failed() {
    let tmp = TempDir::new().unwrap();
    let (_dd, mut svc, id) = project_with_clip(&tmp).unwrap();
    create_draft(&mut svc, &id).unwrap();
    let (mel, rev) = svc.lock_melody("lock", &id, 3, "d1").unwrap();
    let saved_rev = svc.save_project(&id, "Export Dir Failure").unwrap();
    assert_eq!(saved_rev, rev);

    let dir_target = tmp.path().join("cannot-replace-dir.pdf");
    fs::create_dir(&dir_target).unwrap();

    let job = svc
        .submit_export(
            "export-dir",
            &id,
            saved_rev,
            mel.melody_id(),
            None,
            PlaybackMode::SteadyTempo,
            None,
            ExportFormat::Pdf,
            &dir_target,
        )
        .unwrap();
    let record = ExportRecord {
        export_id: "e_dir_fail".into(),
        project_id: id.clone(),
        melody_id: mel.melody_id().into(),
        arrangement_id: None,
        mode: PlaybackMode::SteadyTempo,
        map_id: None,
        format: ExportFormat::Pdf,
        output_path: dir_target.to_string_lossy().into(),
        created_at: 789,
    };

    let err = svc
        .complete_export_job(&job.job_id, record, b"new-export")
        .unwrap_err();
    assert_eq!(err.code, humfolio_core::ErrorCode::ExportFailed);
    assert!(dir_target.is_dir());
    assert_eq!(
        svc.query_job(&job.job_id).unwrap().state,
        humfolio_core::JobState::Failed
    );
    let disk = svc.open_project(&id).unwrap();
    assert_eq!(disk.project.rev, saved_rev);
    assert!(disk.exports.is_empty());
}
