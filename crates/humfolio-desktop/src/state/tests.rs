use super::*;

#[test]
fn failed_preference_writes_are_visible_and_retryable() {
    let tmp = tempfile::tempdir().unwrap();
    let dd = DataDir::at(tmp.path().into()).unwrap();
    let mut app = AppController::open(dd.clone(), vec![]).unwrap();
    // A directory at the file path forces atomic rename to fail on every OS.
    std::fs::create_dir(dd.ui_preferences_path()).unwrap();
    app.switch_language(Locale::Es);
    app.switch_view(ScoreView::Staff);
    app.toggle_note_names();
    assert!(app.preferences_unsaved());
    assert_eq!(app.recent_errors, vec![ErrorCode::StorageFull; 3]);
    std::fs::remove_dir(dd.ui_preferences_path()).unwrap();
    app.save_preferences();
    assert!(!app.preferences_unsaved());
    assert_eq!(&dd.load_ui_preferences(), app.prefs());
}

#[test]
fn deletion_requires_explicit_confirmation_and_clears_the_active_take() {
    use rfd::MessageDialogResult::{Cancel, No, Yes};
    let tmp = tempfile::tempdir().unwrap();
    let dd = DataDir::at(tmp.path().into()).unwrap();
    let mut app = AppController::open(dd.clone(), vec![]).unwrap();
    let id = app.load_builtin_demo().unwrap();
    app.service.save_project(&id, "Demo").unwrap();
    for decision in [No, Cancel] {
        app.delete_saved_project(&id, decision).unwrap();
        assert!(dd.project_db_path(&id).exists());
        assert_eq!(app.active_project_id.as_ref(), Some(&id));
        assert!(app.active_prepared_clip.is_some());
    }
    app.delete_saved_project(&id, Yes).unwrap();
    assert!(!dd.project_dir(&id).exists());
    assert!(app.active_project_id.is_none());
    assert!(app.active_prepared_clip.is_none());
    assert!(app.active_decoded.is_none());
    assert!(app.active_waveform.is_none());
    assert!(app.session.selected_event_id.is_none());
    assert_eq!(app.step, StepPage::Record);
}

fn take(seconds: u64, level: f32) -> RecordedTake {
    let frame_count = seconds * SAMPLE_RATE;
    RecordedTake {
        pcm_48k: vec![level; frame_count as usize],
        channels: 1,
        native_sample_rate: SAMPLE_RATE,
        frame_count,
        downbeat_frame: 0,
        peak_rms: level,
        device_name: "Test mic".into(),
        dropped_samples: 0,
        stream_interrupted: false,
        stream_error: None,
    }
}

#[test]
fn count_in_stays_available_for_pickups_but_is_outside_default_selection() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app =
        AppController::open(DataDir::at(tmp.path().join("appdata")).unwrap(), vec![]).unwrap();
    let mut recording = take(7, 0.2);
    recording.downbeat_frame = 2 * SAMPLE_RATE;
    recording.pcm_48k[..recording.downbeat_frame as usize].fill(0.1);
    assert_eq!(app.accept_recording(recording).unwrap(), 5.);
    assert_eq!(app.active_duration_sec(), 7.);
    let (stereo, origin) = app.selection_preview_stereo_48k().unwrap();
    assert_eq!(origin, 2.);
    assert_eq!(stereo.len(), 480_000);
    assert!(stereo.iter().all(|&s| s == 0.2));
    app.nudge_trim_start(-0.25);
    assert_eq!(app.selection_preview_stereo_48k().unwrap().0[0], 0.1);
    let mut too_short = take(6, 0.5);
    too_short.downbeat_frame = 2 * SAMPLE_RATE;
    assert_eq!(
        app.accept_recording(too_short).unwrap_err().code,
        ErrorCode::ClipRange
    );
    assert_eq!(app.active_duration_sec(), 7.);
}

#[test]
fn silent_capture_keeps_previous_audio_and_project() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app =
        AppController::open(DataDir::at(tmp.path().join("appdata")).unwrap(), vec![]).unwrap();
    for duration in [0, 6] {
        let err = app.accept_recording(take(duration, 0.0)).unwrap_err();
        assert_eq!(err.code, ErrorCode::MicDenied);
        assert!(app.active_decoded.is_none());
        assert!(matches!(
            app.recording_feedback,
            RecordingFeedback::CaptureEmpty { .. }
        ));
    }

    let project = app.load_builtin_demo().unwrap();
    let previous_label = app.waveform_source_label.clone();
    let previous = app.selection_preview_stereo_48k().unwrap();
    let err = app.accept_recording(take(6, 0.0)).unwrap_err();
    assert_eq!(err.code, ErrorCode::MicDenied);
    assert_eq!(app.active_project_id.as_ref(), Some(&project));
    assert_eq!(app.waveform_source_label, previous_label);
    assert_eq!(app.selection_preview_stereo_48k().unwrap(), previous);
}

#[test]
fn quiet_capture_is_still_playable() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app =
        AppController::open(DataDir::at(tmp.path().join("appdata")).unwrap(), vec![]).unwrap();
    assert_eq!(app.accept_recording(take(5, 0.001)).unwrap(), 5.0);
    assert!(matches!(
        app.recording_feedback,
        RecordingFeedback::CapturedSilent { .. }
    ));
    let (stereo, _) = app.selection_preview_stereo_48k().unwrap();
    assert_eq!(stereo.len(), 480_000);
    assert!(stereo.iter().all(|sample| *sample == 0.001));
}

#[test]
fn device_lost_capture_surfaces_error_and_missing_worker_recovers() {
    let tmp = tempfile::tempdir().unwrap();
    let dd = DataDir::at(tmp.path().join("appdata")).unwrap();
    let mut app = AppController::open(dd, vec![]).unwrap();

    // DEVICE_LOST during capture surfaces DeviceLost error while preserving audio for review.
    let mut interrupted = take(6, 0.0);
    interrupted.stream_interrupted = true;
    interrupted.stream_error = Some("mic disconnected".into());
    assert_eq!(
        app.accept_recording(interrupted).unwrap_err().code,
        ErrorCode::DeviceLost
    );
    assert!(app.recent_errors.contains(&ErrorCode::DeviceLost));

    // MODEL_UNAVAILABLE from a broken subprocess worker leaves the controller idle and usable.
    app.load_builtin_demo().unwrap();
    let prev_pid = app.active_project_id.clone();
    app.subprocess_worker = Some(humfolio_infer::SubprocessWorkerClient::new(
        tmp.path().join("missing_worker_bin"),
    ));
    let err = app.analyze_loaded_selection(Some("Broken")).unwrap_err();
    assert_eq!(err.code, ErrorCode::ModelUnavailable);
    assert!(!app.has_active_job());
    assert_eq!(app.active_project_id, prev_pid);

    // Switching back to in-process execution recovers cleanly.
    app.subprocess_worker = None;
    let recovered = app.analyze_loaded_selection(Some("Recovered")).unwrap();
    assert!(recovered != prev_pid.unwrap());
}

#[test]
fn rapid_preview_jobs_supersede_and_stop_audio_cancels_preview() {
    let tmp = tempfile::tempdir().unwrap();
    let dd = DataDir::at(tmp.path().join("appdata")).unwrap();
    let mut app = AppController::open(dd, vec![]).unwrap();
    let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
    let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
    let gate_rx = std::sync::Arc::new(std::sync::Mutex::new(gate_rx));

    let rx1 = std::sync::Arc::clone(&gate_rx);
    let cancelled_first = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag1 = std::sync::Arc::clone(&cancelled_first);
    app.schedule_preview(move |control| {
        let _ = started_tx.send(());
        if let Ok(guard) = rx1.lock() {
            let _ = guard.recv_timeout(std::time::Duration::from_secs(2));
        }
        flag1.store(
            control.cancel.load(std::sync::atomic::Ordering::Acquire),
            std::sync::atomic::Ordering::Release,
        );
        Ok(Box::new(|_| Ok("first".into())))
    })
    .unwrap();
    started_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    assert!(app.has_active_job());

    // Second preview supersedes the first without failing with "another task is running".
    app.schedule_preview(move |_| Ok(Box::new(|_| Ok("second".into()))))
        .unwrap();
    let _ = gate_tx.send(());
    let winner = app.wait_for_background().unwrap();
    assert_eq!(winner, "second");
    assert!(cancelled_first.load(std::sync::atomic::Ordering::Acquire));

    // stop_audio cancels an in-flight preview job without touching non-preview tasks.
    app.schedule_preview(move |_| {
        std::thread::sleep(std::time::Duration::from_millis(50));
        Ok(Box::new(|_| Ok("cancelled".into())))
    })
    .unwrap();
    assert!(app.has_active_job());
    app.stop_audio();
    assert!(!app.has_active_job());
    assert!(app.poll_async_job().is_none());
}
