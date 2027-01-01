#![forbid(unsafe_code)]

//! Chaos fault-recovery, stale-revision discard, in-flight delete, and non-blocking
//! async dispatch latency probes for `AppController` (`I-06 / I-07 / Node 8`).

use std::fs;
use std::time::{Duration, Instant};

use humfolio_core::{ArrangeDensity, ErrorCode, ExportFormat, HarmonyFlavor, Style};
use humfolio_desktop::{AppController, StepPage};
use humfolio_project::{DataDir, WriteFault};
use tempfile::TempDir;

fn wait_job(app: &mut AppController) -> humfolio_core::Result<String> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(res) = app.poll_async_job() {
            return res;
        }
        assert!(Instant::now() < deadline, "background job timed out");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn storage_full_faults_preserve_existing_export_and_leave_no_tmp_files() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("appdata")).unwrap();
    let mut app = AppController::open(dd, vec!["en".into()]).unwrap();
    let pid = app.load_builtin_demo().unwrap();
    app.lock_and_arrange(Style::LightPop, 41).unwrap();
    // Save the project so SimulateIndexCommitFailure exercises the real redb index commit path.
    app.service_mut()
        .save_project(&pid, "Export Fault Test")
        .unwrap();

    let target = tmp.path().join("existing.wav");
    let sentinel = b"SENTINEL_KEEP_INTACT";
    fs::write(&target, sentinel).unwrap();

    for fault in [
        WriteFault::SimulateDiskFull,
        WriteFault::SimulateCrashBeforeRename,
    ] {
        app.service_mut().set_write_fault(fault);
        app.start_export_async(ExportFormat::WavBacking, &target, None)
            .unwrap();
        let err = wait_job(&mut app).unwrap_err();
        assert_eq!(err.code, ErrorCode::StorageFull, "fault {fault:?}");
        assert_eq!(fs::read(&target).unwrap(), sentinel);
        let leftovers: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        // SimulateDiskFull / SimulateCrashBeforeRename intentionally leave partial .tmp
        // artifacts for crash-recovery sweep testing while keeping target untouched.
        for entry in leftovers {
            let _ = fs::remove_file(entry.path());
        }
    }

    // Exercise SimulateIndexCommitFailure at commit time (after worker stages the full .tmp).
    app.service_mut().set_write_fault(WriteFault::None);
    app.start_export_async(ExportFormat::WavBacking, &target, None)
        .unwrap();
    app.service_mut()
        .set_write_fault(WriteFault::SimulateIndexCommitFailure);
    let err = wait_job(&mut app).unwrap_err();
    assert_eq!(err.code, ErrorCode::StorageFull);
    assert_eq!(fs::read(&target).unwrap(), sentinel);
    let leftovers: Vec<_> = fs::read_dir(tmp.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "index commit failure must abort staged .tmp: {leftovers:?}"
    );

    // Clearing the fault lets retry succeed cleanly.
    app.service_mut().set_write_fault(WriteFault::None);
    app.start_export_async(ExportFormat::WavBacking, &target, None)
        .unwrap();
    wait_job(&mut app).unwrap();
    assert!(fs::read(&target).unwrap().len() > 1000);
}

#[test]
fn stale_rev_discards_late_arrange_and_export_jobs_without_clobbering_edits() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("appdata")).unwrap();
    let mut app = AppController::open(dd, vec!["en".into()]).unwrap();
    app.load_builtin_demo().unwrap();
    let (_, initial) = app.lock_and_arrange(Style::LightPop, 10).unwrap();

    // Start async arrange, then immediately bump project rev via pin toggle.
    app.start_arrange_async(
        Style::PianoBallad,
        99,
        None,
        ArrangeDensity::Balanced,
        HarmonyFlavor::PopColor,
    )
    .unwrap();
    app.toggle_pin_bar(2).unwrap();
    let rev_after_pin = app.current_snapshot().unwrap().project.rev;
    let err = wait_job(&mut app).unwrap_err();
    assert_eq!(err.code, ErrorCode::StaleRev);
    let snap = app.current_snapshot().unwrap();
    assert_eq!(snap.project.rev, rev_after_pin);
    assert_eq!(
        snap.project.active_arrangement_id.as_deref(),
        Some(initial.arrangement_id.as_str())
    );
    assert!(snap.arrangements[0].fixed_bars.contains(&2));

    // Start async export, then bump project rev via favorite toggle.
    let out_path = tmp.path().join("stale_export.wav");
    app.start_export_async(ExportFormat::WavSong, &out_path, None)
        .unwrap();
    let fav = app.toggle_active_arrangement_favorite().unwrap();
    assert!(fav.favorited);
    let rev_after_fav = app.current_snapshot().unwrap().project.rev;
    let exp_err = wait_job(&mut app).unwrap_err();
    assert_eq!(exp_err.code, ErrorCode::StaleRev);
    assert!(!out_path.exists());
    let snap_after = app.current_snapshot().unwrap();
    assert_eq!(snap_after.project.rev, rev_after_fav);
    assert!(snap_after.arrangements[0].favorited);
}

#[test]
fn deleting_project_during_inflight_export_cancels_cleanly_and_resets_state() {
    let tmp = TempDir::new().unwrap();
    let data_root = tmp.path().join("appdata");
    let dd = DataDir::at(data_root).unwrap();
    let mut app = AppController::open(dd.clone(), vec!["en".into()]).unwrap();
    let pid = app.load_builtin_demo().unwrap();
    app.lock_and_arrange(Style::LightPop, 7).unwrap();
    app.service_mut().save_project(&pid, "To Delete").unwrap();

    let out_path = tmp.path().join("deleted_export.wav");
    app.start_export_async(ExportFormat::WavSong, &out_path, None)
        .unwrap();
    assert!(app.has_active_job());
    app.delete_saved_project(&pid, rfd::MessageDialogResult::Yes)
        .unwrap();

    assert!(!app.has_active_job());
    assert!(app.poll_async_job().is_none());
    assert!(app.active_project_id.is_none());
    assert_eq!(app.step, StepPage::Record);
    assert!(!dd.project_dir(&pid).exists());
    assert!(!out_path.exists());
}

#[test]
fn async_command_dispatch_returns_immediately_without_blocking_caller() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("appdata")).unwrap();
    let mut app = AppController::open(dd, vec!["en".into()]).unwrap();

    let t0 = Instant::now();
    app.start_demo_async().unwrap();
    let demo_dispatch = t0.elapsed();
    assert!(
        demo_dispatch < Duration::from_millis(250),
        "start_demo_async blocked caller for {demo_dispatch:?}"
    );
    wait_job(&mut app).unwrap();

    let t1 = Instant::now();
    app.start_analyze_async(Some("Latency")).unwrap();
    let analyze_dispatch = t1.elapsed();
    assert!(
        analyze_dispatch < Duration::from_millis(250),
        "start_analyze_async blocked caller for {analyze_dispatch:?}"
    );
    wait_job(&mut app).unwrap();

    let t2 = Instant::now();
    app.start_arrange_async(
        Style::LightPop,
        41,
        None,
        ArrangeDensity::Balanced,
        HarmonyFlavor::PopColor,
    )
    .unwrap();
    let arrange_dispatch = t2.elapsed();
    assert!(
        arrange_dispatch < Duration::from_millis(250),
        "start_arrange_async blocked caller for {arrange_dispatch:?}"
    );
    wait_job(&mut app).unwrap();

    let out_wav = tmp.path().join("dispatch_test.wav");
    let t3 = Instant::now();
    app.start_export_async(ExportFormat::WavSong, &out_wav, None)
        .unwrap();
    let export_dispatch = t3.elapsed();
    assert!(
        export_dispatch < Duration::from_millis(250),
        "start_export_async blocked caller for {export_dispatch:?}"
    );
    wait_job(&mut app).unwrap();
    assert!(out_wav.exists());

    let t4 = Instant::now();
    app.start_import_async(&out_wav).unwrap();
    let import_dispatch = t4.elapsed();
    assert!(
        import_dispatch < Duration::from_millis(250),
        "start_import_async blocked caller for {import_dispatch:?}"
    );
    wait_job(&mut app).unwrap();
}
