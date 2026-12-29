#![forbid(unsafe_code)]

//! WP-02 DoD contract tests (`T-A01` through `T-A06`).

use std::fs;

use humfolio_core::{
    Arrangement, ArrangementTrack, BeatAnchor, Draft, EditOp, ErrorCode, ExportFormat,
    ExportRecord, JobState, KeySignature, Meter, OriginKind, PlaybackMode, ScoreNote, SourceClip,
    Style, TrackEvent, TrackRole, SAMPLE_RATE,
};
use humfolio_project::{ArrangeRequest, DataDir, ProjectService, WriteFault};
use tempfile::TempDir;

fn sample_clip(project_id: &str) -> SourceClip {
    SourceClip {
        clip_id: "c1".into(),
        project_id: project_id.into(),
        source_offset_frames: 12 * SAMPLE_RATE,
        frame_count: 10 * SAMPLE_RATE,
        sample_rate: SAMPLE_RATE,
        channels: 1,
        sha256: "deadbeef".into(),
        origin_kind: OriginKind::Imported,
        created_at: 100,
    }
}

fn sample_draft(project_id: &str, draft_id: &str, pitch: u8) -> Draft {
    Draft {
        draft_id: draft_id.into(),
        project_id: project_id.into(),
        draft_rev: 1,
        base_melody_id: None,
        clip_id: "c1".into(),
        meter: Meter::FourFour,
        bpm: 96,
        key_sig: KeySignature::C_MAJOR,
        pickup_ticks: 0,
        has_beat_grid: true,
        notes: vec![ScoreNote {
            event_id: "n1".into(),
            pitch,
            onset_tick: 0,
            duration_tick: 480,
            source_event_ids: vec!["r1".into()],
            source_frame_range: Some((0, 24_000)),
            spelling_override: None,
            confirmed_doubt: false,
            doubt_reasons: Vec::new(),
        }],
        manual_edit_ids: Vec::new(),
    }
}

fn sample_arrangement(project_id: &str, melody_id: &str) -> Arrangement {
    Arrangement {
        arrangement_id: "a1".into(),
        project_id: project_id.into(),
        melody_id: melody_id.into(),
        parent_arrangement_id: None,
        style: Style::LightPop,
        seed: 41,
        density: Default::default(),
        harmony_flavor: Default::default(),
        lead_timbre: Default::default(),
        template_version: "1.0".into(),
        chords: vec![],
        fixed_bars: vec![],
        tracks: vec![ArrangementTrack {
            track_id: "t_piano".into(),
            name: "Piano".into(),
            role: TrackRole::Piano,
            timbre: None,
            gain_db: 0.0,
            muted: false,
            events: vec![TrackEvent {
                bar_index: 1,
                pitch: 60,
                onset_tick: 0,
                duration_tick: 480,
                velocity: 80,
            }],
        }],
        favorited: false,
        created_at: 200,
    }
}

/// T-A01: `(projectId, requestId)` idempotency deduplication, REQUEST_CONFLICT on payload mismatch, and STALE_REV.
#[test]
fn t_a01_idempotency_conflict_and_stale_rev() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().to_path_buf()).unwrap();
    let (mut svc, _) = ProjectService::open(dd).unwrap();

    let prj = svc.create_project("req_create", Some("Song A")).unwrap();
    let (_, rev2) = svc
        .commit_clip(
            "req_clip",
            &prj.project_id,
            prj.rev,
            sample_clip(&prj.project_id),
            &[0u8; 64],
        )
        .unwrap();
    assert_eq!(rev2, 2);

    // Same (projectId, requestId) + same payload -> returns exact same JobRecord
    let j1 = svc
        .submit_analyze(
            "req_ana",
            &prj.project_id,
            rev2,
            "c1",
            Some(96),
            Some(Meter::FourFour),
        )
        .unwrap();
    let j2 = svc
        .submit_analyze(
            "req_ana",
            &prj.project_id,
            rev2,
            "c1",
            Some(96),
            Some(Meter::FourFour),
        )
        .unwrap();
    assert_eq!(j1.job_id, j2.job_id);

    // Same (projectId, requestId) + different payload -> REQUEST_CONFLICT
    let conflict = svc
        .submit_analyze(
            "req_ana",
            &prj.project_id,
            rev2,
            "c1",
            Some(120),
            Some(Meter::FourFour),
        )
        .unwrap_err();
    assert_eq!(conflict.code, ErrorCode::RequestConflict);

    // Stale baseRev -> STALE_REV
    let stale = svc
        .submit_analyze(
            "req_ana2",
            &prj.project_id,
            rev2 - 1,
            "c1",
            Some(96),
            Some(Meter::FourFour),
        )
        .unwrap_err();
    assert_eq!(stale.code, ErrorCode::StaleRev);
}

/// T-A02: Late analysis result finishing AFTER newer edits MUST NOT overwrite active draft (`I-06`).
#[test]
fn t_a02_late_analysis_never_overwrites_edits() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().to_path_buf()).unwrap();
    let (mut svc, _) = ProjectService::open(dd).unwrap();

    let prj = svc.create_project("r0", Some("Late Test")).unwrap();
    let (_, rev2) = svc
        .commit_clip(
            "r1",
            &prj.project_id,
            prj.rev,
            sample_clip(&prj.project_id),
            &[1u8; 32],
        )
        .unwrap();

    // First analysis completes -> rev3 (draft d1, pitch 67)
    let j_init = svc
        .submit_analyze(
            "r2",
            &prj.project_id,
            rev2,
            "c1",
            Some(96),
            Some(Meter::FourFour),
        )
        .unwrap();
    svc.mark_job_running(&j_init.job_id, 0.5).unwrap();
    let ev_init = svc
        .complete_analyze_job(&j_init.job_id, sample_draft(&prj.project_id, "d1", 67))
        .unwrap();
    assert_eq!(ev_init.state, JobState::Succeeded);
    assert_eq!(ev_init.rev, 3);

    // Start second analysis at rev3, THEN user edits draft to rev4 (pitch 67 -> 69)
    let j_late = svc
        .submit_analyze(
            "r3",
            &prj.project_id,
            3,
            "c1",
            Some(98),
            Some(Meter::FourFour),
        )
        .unwrap();
    svc.mark_job_running(&j_late.job_id, 0.2).unwrap();

    let (_, rev4) = svc
        .apply_edits(
            "r4",
            &prj.project_id,
            3,
            "d1",
            EditOp::ShiftPitch {
                event_id: "n1".into(),
                semitones: 2,
            },
        )
        .unwrap();
    assert_eq!(rev4, 4);

    // Late analysis returns with pitch 60 -> MUST fail with STALE_REV and leave active draft at pitch 69!
    let ev_late = svc
        .complete_analyze_job(&j_late.job_id, sample_draft(&prj.project_id, "d_stale", 60))
        .unwrap();
    assert_eq!(ev_late.state, JobState::Failed);
    assert_eq!(ev_late.error_code, Some(ErrorCode::StaleRev));
    assert_eq!(ev_late.rev, 4);

    let snap = svc.get_live_snapshot(&prj.project_id).unwrap();
    assert_eq!(snap.project.active_draft_id.as_deref(), Some("d1"));
    assert_eq!(snap.drafts[0].notes[0].pitch, 69);
    assert_eq!(svc.stale_candidates(&prj.project_id).len(), 1);
}

/// T-A03: Simulated disk-full / mid-write power loss keeps last committed index & export intact; restart sweeps orphan `.tmp` (`I-07`).
#[test]
fn t_a03_atomic_rollback_and_startup_tmp_sweep() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().to_path_buf()).unwrap();
    let external_export = tmp.path().join("my_song.wav");
    fs::write(&external_export, b"VALID_PREVIOUS_EXPORT").unwrap();

    let pid = {
        let (mut svc, _) = ProjectService::open(dd.clone()).unwrap();
        let prj = svc.create_project("r0", Some("V1")).unwrap();
        let (_, rev2) = svc
            .commit_clip(
                "r1",
                &prj.project_id,
                prj.rev,
                sample_clip(&prj.project_id),
                &[7u8; 32],
            )
            .unwrap();
        let j = svc
            .submit_analyze(
                "r2",
                &prj.project_id,
                rev2,
                "c1",
                Some(96),
                Some(Meter::FourFour),
            )
            .unwrap();
        svc.complete_analyze_job(&j.job_id, sample_draft(&prj.project_id, "d1", 67))
            .unwrap();
        let (mel, rev4) = svc.lock_melody("r3", &prj.project_id, 3, "d1").unwrap();
        let j_arr = svc
            .submit_arrange(
                &prj.project_id,
                ArrangeRequest {
                    request_id: "r4".into(),
                    base_rev: rev4,
                    melody_id: mel.melody_id().into(),
                    style: Style::LightPop,
                    seed: 41,
                    fixed_bars: vec![],
                    target_bars: vec![],
                    parent_arrangement_id: None,
                },
            )
            .unwrap();
        svc.complete_arrange_job(
            &j_arr.job_id,
            sample_arrangement(&prj.project_id, mel.melody_id()),
            mel.notes(),
        )
        .unwrap();
        // Good save at rev 5
        let saved_rev = svc.save_project(&prj.project_id, "Saved Rev 5").unwrap();
        assert_eq!(saved_rev, 5);

        // Inject disk-full during subsequent save -> STORAGE_FULL, leaves rev5 intact and orphan .tmp
        svc.set_write_fault(WriteFault::SimulateDiskFull);
        let save_err = svc
            .save_project(&prj.project_id, "Corrupted Title")
            .unwrap_err();
        assert_eq!(save_err.code, ErrorCode::StorageFull);

        // Inject crash-before-rename during export -> EXPORT_FAILED, previous export untouched
        svc.set_write_fault(WriteFault::SimulateCrashBeforeRename);
        let j_exp = svc
            .submit_export(
                "r5",
                &prj.project_id,
                5,
                mel.melody_id(),
                Some("a1"),
                PlaybackMode::SteadyTempo,
                None,
                ExportFormat::WavBacking,
                &external_export,
            )
            .unwrap();
        let exp_err = svc
            .complete_export_job(
                &j_exp.job_id,
                ExportRecord {
                    export_id: "e1".into(),
                    project_id: prj.project_id.clone(),
                    melody_id: mel.melody_id().into(),
                    arrangement_id: Some("a1".into()),
                    mode: PlaybackMode::SteadyTempo,
                    map_id: None,
                    format: ExportFormat::WavBacking,
                    output_path: external_export.to_string_lossy().into(),
                    created_at: 300,
                },
                b"NEW_TRUNCATED_DATA",
            )
            .unwrap_err();
        assert_eq!(exp_err.code, ErrorCode::ExportFailed);
        assert_eq!(
            fs::read(&external_export).unwrap(),
            b"VALID_PREVIOUS_EXPORT"
        );

        prj.project_id
    };

    // Restart service -> sweeps orphan `.tmp` artifacts AND restores intact rev 5 project!
    let (mut svc2, report) = ProjectService::open(dd).unwrap();
    assert!(
        report.removed_orphan_tmps >= 1,
        "expected startup sweep to clean orphan .tmp files"
    );
    let reopened = svc2.open_project(&pid).unwrap();
    assert_eq!(reopened.project.title, "Saved Rev 5");
    assert_eq!(reopened.project.rev, 5);
    assert_eq!(reopened.clips[0].source_offset_frames, 12 * SAMPLE_RATE);
}

/// T-A04: Deleting while render is in-flight cancels jobs, blocks late resurrection, and preserves external files (`I-07`).
#[test]
fn t_a04_delete_during_render_prevents_resurrection_and_preserves_externals() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("appdata")).unwrap();
    let ext_source = tmp.path().join("external_recording.m4a");
    let ext_export = tmp.path().join("exported_backing.wav");
    fs::write(&ext_source, b"EXTERNAL_SOURCE_AUDIO").unwrap();
    fs::write(&ext_export, b"EXTERNAL_EXPORTED_WAV").unwrap();

    let (mut svc, _) = ProjectService::open(dd.clone()).unwrap();
    let prj = svc.create_project("r0", Some("ToDelete")).unwrap();
    let (_, rev2) = svc
        .commit_clip(
            "r1",
            &prj.project_id,
            prj.rev,
            sample_clip(&prj.project_id),
            &[2u8; 32],
        )
        .unwrap();
    let j_ana = svc
        .submit_analyze(
            "r2",
            &prj.project_id,
            rev2,
            "c1",
            Some(96),
            Some(Meter::FourFour),
        )
        .unwrap();
    svc.complete_analyze_job(&j_ana.job_id, sample_draft(&prj.project_id, "d1", 67))
        .unwrap();
    let (mel, rev4) = svc.lock_melody("r3", &prj.project_id, 3, "d1").unwrap();
    let j_arr = svc
        .submit_arrange(
            &prj.project_id,
            ArrangeRequest {
                request_id: "r4".into(),
                base_rev: rev4,
                melody_id: mel.melody_id().into(),
                style: Style::LightPop,
                seed: 7,
                fixed_bars: vec![],
                target_bars: vec![],
                parent_arrangement_id: None,
            },
        )
        .unwrap();
    svc.complete_arrange_job(
        &j_arr.job_id,
        sample_arrangement(&prj.project_id, mel.melody_id()),
        mel.notes(),
    )
    .unwrap();
    svc.save_project(&prj.project_id, "ToDelete").unwrap();

    // Start in-flight export job, then delete project BEFORE export completes
    let j_exp = svc
        .submit_export(
            "r5",
            &prj.project_id,
            5,
            mel.melody_id(),
            Some("a1"),
            PlaybackMode::SteadyTempo,
            None,
            ExportFormat::WavBacking,
            &ext_export,
        )
        .unwrap();
    svc.mark_job_running(&j_exp.job_id, 0.5).unwrap();

    let del_job = svc.delete_project("r_del", &prj.project_id, true).unwrap();
    assert_eq!(del_job.state, JobState::Succeeded);
    assert!(!dd.project_dir(&prj.project_id).exists());
    assert!(svc.list_saved_projects().unwrap().is_empty());

    // Late export arrives after delete -> MUST fail and MUST NOT resurrect project or overwrite external file
    let late_err = svc
        .complete_export_job(
            &j_exp.job_id,
            ExportRecord {
                export_id: "e_late".into(),
                project_id: prj.project_id.clone(),
                melody_id: mel.melody_id().into(),
                arrangement_id: Some("a1".into()),
                mode: PlaybackMode::SteadyTempo,
                map_id: None,
                format: ExportFormat::WavBacking,
                output_path: ext_export.to_string_lossy().into(),
                created_at: 400,
            },
            b"RESURRECTED_BYTES",
        )
        .unwrap_err();
    assert_eq!(late_err.code, ErrorCode::InvalidTransition);
    assert!(svc.list_saved_projects().unwrap().is_empty());

    // External source and external export are untouched!
    assert_eq!(fs::read(&ext_source).unwrap(), b"EXTERNAL_SOURCE_AUDIO");
    assert_eq!(fs::read(&ext_export).unwrap(), b"EXTERNAL_EXPORTED_WAV");
}

/// T-A05: Unsaved temp session cleaned on normal close AND swept on restart after simulated crash (`I-07`).
#[test]
fn t_a05_temp_session_cleanup_and_crash_sweep() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().to_path_buf()).unwrap();

    // 1. Normal close cleans temp session immediately
    {
        let (mut svc1, _) = ProjectService::open(dd.clone()).unwrap();
        let s1_dir = dd.tmp_session_dir(svc1.session_id());
        let p1 = svc1.create_project("r0", None).unwrap();
        svc1.commit_clip(
            "r1",
            &p1.project_id,
            p1.rev,
            sample_clip(&p1.project_id),
            &[3u8; 32],
        )
        .unwrap();
        assert!(s1_dir.exists());
        svc1.close_temp_session().unwrap();
        assert!(!s1_dir.exists());
    }

    // 2. Simulated SIGKILL (drop without close_temp_session) -> next startup sweeps it automatically
    let crashed_dir = {
        let (mut svc2, _) = ProjectService::open(dd.clone()).unwrap();
        let dir = dd.tmp_session_dir(svc2.session_id());
        let p2 = svc2.create_project("r0", None).unwrap();
        svc2.commit_clip(
            "r1",
            &p2.project_id,
            p2.rev,
            sample_clip(&p2.project_id),
            &[4u8; 32],
        )
        .unwrap();
        assert!(dir.exists());
        dir
    };
    assert!(crashed_dir.exists());
    let (_svc3, sweep) = ProjectService::open(dd).unwrap();
    assert_eq!(sweep.removed_temp_sessions, 1);
    assert!(!crashed_dir.exists());
}

/// T-A06: Out-of-table state transitions return INVALID_TRANSITION without bumping `rev` (`02 §8.3`).
#[test]
fn t_a06_illegal_state_transitions_rejected() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().to_path_buf()).unwrap();
    let (mut svc, _) = ProjectService::open(dd).unwrap();

    let prj = svc.create_project("r0", Some("Empty")).unwrap();
    // LockMelody in TempEmpty -> INVALID_TRANSITION
    let err1 = svc
        .lock_melody("r1", &prj.project_id, prj.rev, "d1")
        .unwrap_err();
    assert_eq!(err1.code, ErrorCode::InvalidTransition);
    // Arrange in TempEmpty -> INVALID_TRANSITION
    let err2 = svc
        .submit_arrange(
            &prj.project_id,
            ArrangeRequest {
                request_id: "r2".into(),
                base_rev: prj.rev,
                melody_id: "m1".into(),
                style: Style::PianoBallad,
                seed: 1,
                fixed_bars: vec![],
                target_bars: vec![],
                parent_arrangement_id: None,
            },
        )
        .unwrap_err();
    assert_eq!(err2.code, ErrorCode::InvalidTransition);
    // UpdateBeatMap in TempEmpty -> INVALID_TRANSITION
    let err3 = svc
        .update_beat_map(
            "r3",
            &prj.project_id,
            prj.rev,
            "m1",
            vec![
                BeatAnchor {
                    tick: 0,
                    frame: 100,
                },
                BeatAnchor {
                    tick: 480,
                    frame: 24100,
                },
            ],
            Some(10.0),
        )
        .unwrap_err();
    assert_eq!(err3.code, ErrorCode::InvalidTransition);

    // rev stayed 1 throughout all rejected calls
    assert_eq!(
        svc.get_live_snapshot(&prj.project_id).unwrap().project.rev,
        1
    );
}
