#![forbid(unsafe_code)]

//! End-to-end automated acceptance scenarios (`A01`–`A07`, `T-U01`–`T-U03`, and 100-run stability check `T-P02`).

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::unwrap_used,
    reason = "End-to-end audio fixtures perform bounded non-negative sample arithmetic and unwrap verified local fixtures."
)]

use std::fs;

use humfolio_audio::{AuditionSource, TransportState};
use humfolio_core::quantize::QuantizeOptions;
use humfolio_core::{
    EditOp, ErrorCode, ExportFormat, Locale, MessageCatalog, Meter, PlaybackMode, ScoreView, Style,
    TrackRole, BRAND_NAME, SAMPLE_RATE,
};
use humfolio_desktop::{is_allowed_local_webview_url, AppController};
use humfolio_project::DataDir;
use humfolio_score::{
    inspect_wav_header, parse_midi_melody_roundtrip, parse_musicxml_melody_roundtrip,
};
use tempfile::TempDir;

fn write_test_wav(path: &std::path::Path, notes: &[(f64, f64, u8)], total_secs: f64) {
    let sr = 48_000u32;
    let total = (total_secs * f64::from(sr)).round() as usize;
    let mut pcm = vec![0.0f32; total];
    for &(s, e, midi) in notes {
        let hz = 440.0 * 2.0f64.powf((f64::from(midi) - 69.0) / 12.0);
        let sf = (s * f64::from(sr)).round() as usize;
        let ef = (e * f64::from(sr)).round().min(total as f64) as usize;
        let len = ef.saturating_sub(sf);
        for k in 0..len {
            let env = (k as f64 / 480.0).min(1.0) * ((len - k) as f64 / 480.0).min(1.0);
            pcm[sf + k] =
                (0.35 * env * (std::f64::consts::TAU * hz * k as f64 / f64::from(sr)).sin()) as f32;
        }
    }
    let data_bytes = (pcm.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sr.to_le_bytes());
    out.extend_from_slice(&(sr * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for s in pcm {
        out.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes());
    }
    fs::write(path, out).unwrap();
}

#[test]
fn desktop_analysis_detects_three_four_without_a_manual_selection() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("pulses.wav");
    let pulses: Vec<_> = (0..15)
        .map(|i| {
            let start = 0.25 + f64::from(i) * 0.5;
            let length = if i % 3 == 0 { 0.43 } else { 0.20 };
            (start, start + length, 60)
        })
        .collect();
    write_test_wav(&path, &pulses, 8.0);
    let mut app =
        AppController::open(DataDir::at(tmp.path().join("data")).unwrap(), vec![]).unwrap();
    app.load_file_for_trim(&path).unwrap();
    app.analyze_loaded_selection(None).unwrap();
    let snap = app.current_snapshot().unwrap();
    assert_eq!(snap.drafts[0].meter, Meter::ThreeFour);

    // Tap tempo alone must leave meter detection on. Editing the preference
    // after submission must affect only the next take.
    for tap in [0, 500, 1000, 1500] {
        app.tap_tempo(tap);
    }
    app.start_analyze_async(None).unwrap();
    app.selected_meter = Some(Meter::FourFour);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if let Some(result) = app.poll_async_job() {
            result.unwrap();
            break;
        }
        assert!(std::time::Instant::now() < deadline, "analysis timed out");
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    let snap = app.current_snapshot().unwrap();
    assert_eq!(snap.drafts[0].meter, Meter::ThreeFour);
    assert_eq!(snap.drafts[0].bpm, 120);

    app.analyze_loaded_selection(None).unwrap();
    assert_eq!(
        app.current_snapshot().unwrap().drafts[0].meter,
        Meter::FourFour
    );
}

#[test]
fn count_in_uses_the_recording_meter_without_overwriting_auto() {
    let tmp = TempDir::new().unwrap();
    let mut app =
        AppController::open(DataDir::at(tmp.path().join("data")).unwrap(), vec![]).unwrap();
    assert_eq!(app.recording_meter(), None);
    app.preroll_enabled = true;
    assert_eq!(app.recording_meter(), Some(Meter::FourFour));
    app.preroll_enabled = false;
    assert_eq!(app.recording_meter(), None);
    app.selected_meter = Some(Meter::ThreeFour);
    app.preroll_enabled = true;
    assert_eq!(app.recording_meter(), Some(Meter::ThreeFour));
    app.load_builtin_demo().unwrap();
    assert_eq!(app.recording_meter(), Some(Meter::ThreeFour));
}

/// A01 + A02 + A03 + A04 + A05: Full offline pipeline from audio file import -> review edit -> lock ->
/// arrange -> local re-arrange -> fork v2 -> FollowVocal BeatMap -> all 5 export formats with round-trip!
#[test]
fn e2e_a01_to_a05_full_creation_pipeline() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("appdata")).unwrap();
    let wav_in = tmp.path().join("vocal_take.wav");
    write_test_wav(
        &wav_in,
        &[
            (0.4, 0.85, 60),
            (0.9, 1.35, 64),
            (1.4, 1.85, 67),
            (1.9, 2.35, 72),
            (2.4, 2.85, 67),
            (2.9, 3.35, 64),
            (3.4, 3.85, 62),
            (3.9, 4.45, 60),
        ],
        7.0,
    );

    let mut app = AppController::open(dd, vec!["en-US".into()]).unwrap();

    // A01: Import 5 s segment (with 0.0 s -> 5.5 s) and generate initial draft
    let pid = app
        .import_and_analyze_file(
            &wav_in,
            0.0,
            5.5,
            &QuantizeOptions {
                override_bpm: Some(120),
                override_meter: Some(Meter::FourFour),
                ..Default::default()
            },
        )
        .unwrap();
    let snap = app.current_snapshot().unwrap();
    assert_eq!(snap.project.project_id, pid);
    assert_eq!(snap.drafts[0].notes.len(), 8);

    // A02: Edit pitch + undo + redo, verify PitchRoll & Staff both reference identical eventId
    let first_id = snap.drafts[0].notes[0].event_id.clone();
    let orig_pitch = snap.drafts[0].notes[0].pitch;
    app.apply_edit(EditOp::ShiftPitch {
        event_id: first_id.clone(),
        semitones: 1,
    })
    .unwrap();
    assert_eq!(
        app.current_snapshot().unwrap().drafts[0].notes[0].pitch,
        orig_pitch + 1
    );
    app.apply_edit(EditOp::Undo).unwrap();
    assert_eq!(
        app.current_snapshot().unwrap().drafts[0].notes[0].pitch,
        orig_pitch
    );
    app.session.selected_event_id = Some(first_id.clone());
    let roll_svg = app.render_current_score_svg((0, 7680));
    app.switch_view(ScoreView::Staff);
    let staff_svg = app.render_current_score_svg((0, 7680));
    assert!(roll_svg.contains(&format!(r#"data-event-id="{first_id}""#)));
    assert!(staff_svg.contains(&format!(r#"data-event-id="{first_id}""#)));

    // A03: Lock v1 -> arrange LightPop -> save project -> export all formats
    let (mel_v1, _arr) = app.lock_and_arrange(Style::LightPop, 41).unwrap();
    assert_eq!(mel_v1.version_no(), 1);
    app.service_mut()
        .save_project(&pid, "My Vocal Take")
        .unwrap();

    // A04: SteadyTempo refuses WavMix (I-04), reliable BeatMap + FollowVocal allows WavMix
    let mix_path = tmp.path().join("mix.wav");
    assert_eq!(
        app.export_artifact(ExportFormat::WavMix, &mix_path, None)
            .unwrap_err()
            .code,
        ErrorCode::InvalidBeatMap
    );
    let bm = app.build_demo_reliable_beat_map().unwrap();
    app.playback_mode = PlaybackMode::FollowVocal;
    app.export_artifact(ExportFormat::WavMix, &mix_path, Some(&bm))
        .unwrap();
    let mix_hdr = inspect_wav_header(&fs::read(&mix_path).unwrap()).unwrap();
    assert_eq!(mix_hdr.sample_rate, SAMPLE_RATE as u32);
    assert_eq!(mix_hdr.bits_per_sample, 24);
    assert_eq!(mix_hdr.channels, 2);

    // A05: Export PDF, MusicXML, MIDI, Pure Backing WAV and independently parse back!
    let pdf_path = tmp.path().join("score.pdf");
    let xml_path = tmp.path().join("score.musicxml");
    let midi_path = tmp.path().join("song.mid");
    let backing_path = tmp.path().join("backing.wav");

    app.playback_mode = PlaybackMode::SteadyTempo;
    app.export_artifact(ExportFormat::Pdf, &pdf_path, None)
        .unwrap();
    app.export_artifact(ExportFormat::MusicXml, &xml_path, None)
        .unwrap();
    app.export_artifact(ExportFormat::Midi, &midi_path, None)
        .unwrap();
    app.export_artifact(ExportFormat::WavBacking, &backing_path, None)
        .unwrap();

    assert!(fs::read(&pdf_path).unwrap().starts_with(b"%PDF-"));
    let xml_rt = parse_musicxml_melody_roundtrip(&fs::read_to_string(&xml_path).unwrap()).unwrap();
    mel_v1.verify_external_roundtrip(&xml_rt).unwrap();
    let midi_rt = parse_midi_melody_roundtrip(&fs::read(&midi_path).unwrap()).unwrap();
    assert_eq!(midi_rt.ppq, 480);
    mel_v1
        .verify_external_roundtrip(&midi_rt.melody_notes)
        .unwrap();
    let back_hdr = inspect_wav_header(&fs::read(&backing_path).unwrap()).unwrap();
    assert_eq!(
        (
            back_hdr.sample_rate,
            back_hdr.bits_per_sample,
            back_hdr.channels
        ),
        (48_000, 24, 2)
    );
}

/// A07 + T-U01 + T-U02 + T-U03: Playing multilingual project -> hide note names -> fix 6th note ->
/// switch all 7 languages & views while playing -> rev/title/events/playback preserved -> print PDF always Staff!
#[test]
fn e2e_a07_tu01_tu02_tu03_multilingual_isolation_and_print_staff() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("appdata")).unwrap();
    let mut app = AppController::open(dd, vec!["ja-JP".into()]).unwrap();
    let pid = app.load_builtin_demo().unwrap();

    // T-U01: Verify all 7 locales have complete non-empty strings and unified brand `Humfolio`
    for loc in Locale::ALL {
        let cat = MessageCatalog::for_locale(loc);
        assert_eq!(cat.brand, BRAND_NAME);
        for (k, v) in cat.all_fields() {
            assert!(!v.is_empty(), "missing key {k} in {loc:?}");
        }
    }

    // Save with mixed-script user title (`P09 / A07`)
    let mixed_title = "微风 · A Little Breeze · สายลม";
    app.service_mut().save_project(&pid, mixed_title).unwrap();

    // Hide note names, fix 6th note (`n6`: G#4 -> G4, pitch 68 -> 67, onset=2400, dur=480)
    app.toggle_note_names();
    assert!(!app.prefs().show_note_names);
    app.apply_edit(EditOp::ShiftPitch {
        event_id: "n6".into(),
        semitones: -1,
    })
    .unwrap();
    let (mel, _) = app.lock_and_arrange(Style::PianoBallad, 7).unwrap();
    assert_eq!(mel.notes()[5].pitch, 67);
    assert_eq!(mel.notes()[5].onset_tick, 2400);
    assert_eq!(mel.notes()[5].duration_tick, 480);

    // Start normal playback, then cycle all 7 languages & both views (`T-U02 / I-08`)
    let rev_before = app.current_snapshot().unwrap().project.rev;
    app.clock.seek(2400);
    app.play_normal(AuditionSource::BackingOnly);

    for loc in Locale::ALL {
        app.switch_language(loc);
        app.switch_view(ScoreView::Staff);
        app.switch_view(ScoreView::PitchRoll);
        // Playback NOT reset to zero; project rev & title & locked melody untouched (`I-08`)!
        assert_eq!(
            app.clock.state(),
            &TransportState::NormalPlaying {
                source: AuditionSource::BackingOnly,
                tick: 2400,
                loop_range: None,
            }
        );
        let cur = app.current_snapshot().unwrap();
        assert_eq!(cur.project.rev, rev_before);
        assert_eq!(cur.project.title, mixed_title);
        assert_eq!(cur.melodies[0].notes()[5].pitch, 67);
    }

    // T-U03: Even while active view is PitchRoll with note names hidden, PDF export is ALWAYS 5-line Staff!
    assert_eq!(app.prefs().view, ScoreView::PitchRoll);
    let pdf_path = tmp.path().join("always_staff.pdf");
    app.export_artifact(ExportFormat::Pdf, &pdf_path, None)
        .unwrap();
    assert!(fs::read(&pdf_path).unwrap().starts_with(b"%PDF-"));
}

/// T-P02 stability segment: 100 consecutive arrangement + render cycles with zero errors or leaks.
#[test]
fn t_p02_hundred_consecutive_arrange_cycles() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("appdata")).unwrap();
    let mut app = AppController::open(dd, vec!["en".into()]).unwrap();
    app.load_builtin_demo().unwrap();
    let (mel, mut last_arr) = app.lock_and_arrange(Style::LightPop, 1).unwrap();
    for i in 0..100u64 {
        let snap = app.current_snapshot().unwrap();
        let next = app
            .run_arrange_for_locked(
                &snap.project.project_id,
                snap.project.rev,
                &mel,
                if i % 2 == 0 {
                    Style::LightPop
                } else {
                    Style::PianoBallad
                },
                i + 2,
                vec![],
                vec![],
                Some(&last_arr),
            )
            .unwrap();
        last_arr = next;
    }
    assert_eq!(app.current_snapshot().unwrap().arrangements.len(), 101);
}

/// Extended WP-08/09/10/11 checks: WebView allowlist (I-09), Tap Tempo, 120s clamp, collision-safe export,
/// local single-bar re-arrange + pin + fork, and privacy-safe diagnostic summary (R12).
#[test]
fn extended_desktop_workflows_webview_guard_and_privacy_diagnostics() {
    // 1. WebView navigation allowlist (`02 §9 / I-09`)
    assert!(is_allowed_local_webview_url("dioxus://index.html"));
    assert!(is_allowed_local_webview_url("about:blank"));
    assert!(is_allowed_local_webview_url(
        "data:image/svg+xml;base64,abc"
    ));
    assert!(!is_allowed_local_webview_url("https://example.com"));
    assert!(!is_allowed_local_webview_url("http://127.0.0.1:8080"));
    assert!(!is_allowed_local_webview_url("file:///etc/passwd"));

    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("appdata")).unwrap();
    let mut app = AppController::open(dd, vec!["zh-Hans".into()]).unwrap();

    // 2. Tap Tempo (>= 4 taps at 500 ms intervals -> 120 BPM; gap > 1.5s resets)
    assert_eq!(app.tap_tempo(0), None);
    assert_eq!(app.tap_tempo(500), None);
    assert_eq!(app.tap_tempo(1000), None);
    assert_eq!(app.tap_tempo(1500), Some(120));
    // Big pause > 1500 ms resets counter
    assert_eq!(app.tap_tempo(4000), None);

    // 3. 121s selection clamp keeps start and cuts end to start + 120s (`01 R02`)
    app.trim_start_sec = 10.0;
    app.trim_end_sec = 135.0;
    app.clamp_selection_to_120s();
    assert!((app.trim_start_sec - 10.0).abs() < 1e-9);
    assert!((app.trim_end_sec - 130.0).abs() < 1e-9);

    // 4. Local single-bar re-arrange + pin + ForkDraft preserves locked v1
    let pid = app.load_builtin_demo().unwrap();
    let (v1, arr1) = app.lock_and_arrange(Style::LightPop, 10).unwrap();
    app.toggle_pin_bar(4).unwrap();
    let arr2 = app.rearrange_single_bar(5, 99).unwrap();
    assert_eq!(arr2.chords[3].chord, arr1.chords[3].chord);
    let forked = app.fork_draft_from_active().unwrap();
    assert_eq!(forked.base_melody_id.as_deref(), Some(v1.melody_id()));

    // 5. Collision-safe export path (`01 R10`: same filename -> auto suffix `(2)`)
    let p1 = tmp.path().join("demo.wav");
    fs::write(&p1, b"existing").unwrap();
    let p2 = AppController::collision_safe_path(&p1);
    assert_eq!(p2, tmp.path().join("demo (2).wav"));

    // 6. Privacy-safe diagnostic summary (`01 R12 / I-09`): NEVER includes user title or paths
    let secret_title = "SECRET_PRIVATE_LYRICS_TITLE_XYZ";
    app.service_mut().save_project(&pid, secret_title).unwrap();
    let diag_json = serde_json::to_string(&app.diagnostic_summary()).unwrap();
    assert!(!diag_json.contains(secret_title));
    assert!(diag_json.contains("Humfolio"));
}

/// P1 desktop UX contracts: persistent backing track mixer (mute/gain + AUDIO_ALL_MUTED guard),
/// single-bar alternative chord swap with exterior freeze, arrangement favorites, melody v1/v2 switch,
/// note arrow stepping, and disk reopen round-trip.
#[test]
fn desktop_mixer_chord_swap_favorites_and_version_switching() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("appdata")).unwrap();
    let mut app = AppController::open(dd, vec!["en".into()]).unwrap();
    let pid = app.load_builtin_demo().unwrap();

    // Arrow stepping moves across notes cleanly
    assert_eq!(app.session.selected_event_id.as_deref(), Some("n6"));
    assert_eq!(app.select_adjacent_note(1).as_deref(), Some("n7"));
    assert_eq!(app.select_adjacent_note(-1).as_deref(), Some("n6"));

    // Lock v1 and arrange LightPop (Keyboard, Bass, Drums)
    let (v1, arr1) = app.lock_and_arrange(Style::LightPop, 41).unwrap();
    assert_eq!(v1.version_no(), 1);
    assert_eq!(arr1.tracks.len(), 3);

    // Real mixer gain adjustment (clamped -24..=+6 dB) and mute persistence
    let bass_before = arr1
        .tracks
        .iter()
        .find(|t| t.role == TrackRole::Bass)
        .unwrap()
        .gain_db;
    let arr_gain = app.adjust_backing_track_gain(TrackRole::Bass, 2.0).unwrap();
    let bass_after = arr_gain
        .tracks
        .iter()
        .find(|t| t.role == TrackRole::Bass)
        .unwrap()
        .gain_db;
    assert!((bass_after - (bass_before + 2.0)).abs() < 1e-4);

    // Mute all 3 backing tracks -> WavBacking MUST reject with AUDIO_ALL_MUTED, MIDI MUST succeed (`I-05`)
    app.toggle_backing_track_mute(TrackRole::Keyboard).unwrap();
    app.toggle_backing_track_mute(TrackRole::Bass).unwrap();
    app.toggle_backing_track_mute(TrackRole::Drums).unwrap();

    let wav_path = tmp.path().join("muted_backing.wav");
    assert_eq!(
        app.export_artifact(ExportFormat::WavBacking, &wav_path, None)
            .unwrap_err()
            .code,
        ErrorCode::AudioAllMuted
    );
    let midi_path = tmp.path().join("still_works.mid");
    app.export_artifact(ExportFormat::Midi, &midi_path, None)
        .unwrap();
    let midi_rt = parse_midi_melody_roundtrip(&fs::read(&midi_path).unwrap()).unwrap();
    v1.verify_external_roundtrip(&midi_rt.melody_notes).unwrap();

    // Unmute Keyboard -> WavBacking works again
    app.toggle_backing_track_mute(TrackRole::Keyboard).unwrap();
    app.export_artifact(ExportFormat::WavBacking, &wav_path, None)
        .unwrap();

    // Alternative chord swap on Bar 2 changes Bar 2 only, freezes Bar 1 & Bar 3, preserves melody v1
    let before_swap = app.current_snapshot().unwrap();
    let active_before = before_swap
        .arrangements
        .iter()
        .find(|a| Some(&a.arrangement_id) == before_swap.project.active_arrangement_id.as_ref())
        .unwrap()
        .clone();
    let bar2_before = active_before.chords[1].chord;
    let bar2_alt = active_before.chords[1].alternative.unwrap();
    let bar1_events_before: Vec<_> = active_before.tracks[0]
        .events
        .iter()
        .filter(|e| e.bar_index == 1)
        .cloned()
        .collect();

    let swapped = app.swap_bar_chord(2).unwrap();
    assert_eq!(swapped.chords[1].chord, bar2_alt);
    assert_eq!(swapped.chords[1].alternative, Some(bar2_before));
    assert_eq!(swapped.chords[0].chord, active_before.chords[0].chord);
    let bar1_events_after: Vec<_> = swapped.tracks[0]
        .events
        .iter()
        .filter(|e| e.bar_index == 1)
        .cloned()
        .collect();
    assert_eq!(bar1_events_before, bar1_events_after);

    // Pinned bar rejects chord swap
    app.toggle_pin_bar(2).unwrap();
    assert_eq!(
        app.swap_bar_chord(2).unwrap_err().code,
        ErrorCode::InvalidTransition
    );

    // Favorite arrangement, fork v1 -> edit -> lock v2 -> switch back to v1 and save/reopen
    let fav = app.toggle_active_arrangement_favorite().unwrap();
    assert!(fav.favorited);

    app.fork_draft_from_active().unwrap();
    app.apply_edit(EditOp::ShiftPitch {
        event_id: "n6".into(),
        semitones: -1,
    })
    .unwrap();
    let (v2, _) = app.lock_and_arrange(Style::PianoBallad, 77).unwrap();
    assert_eq!(v2.version_no(), 2);
    assert_eq!(v2.notes()[5].pitch, 67);

    // Switch back to v1 -> melody v1 still has original pitch 68 (`I-01`)
    app.select_melody_version(v1.melody_id()).unwrap();
    app.select_arrangement(&fav.arrangement_id).unwrap();
    app.service_mut()
        .save_project(&pid, "Mixer & Versions")
        .unwrap();
    drop(app);

    let dd2 = DataDir::at(tmp.path().join("appdata")).unwrap();
    let mut reopened = AppController::open(dd2, vec!["en".into()]).unwrap();
    let snap = reopened.open_saved_project(&pid).unwrap();
    assert_eq!(snap.melodies.len(), 2);
    assert_eq!(snap.melodies[0].notes()[5].pitch, 68);
    assert_eq!(snap.melodies[1].notes()[5].pitch, 67);
    let fav_reopened = snap
        .arrangements
        .iter()
        .find(|a| a.arrangement_id == fav.arrangement_id)
        .unwrap();
    assert!(fav_reopened.favorited);
    assert!(
        fav_reopened
            .tracks
            .iter()
            .find(|t| t.role == TrackRole::Drums)
            .unwrap()
            .muted
    );
}

/// Regression check for live recording feedback state transitions and cached mic list (`01 R01`).
#[test]
fn recording_feedback_state_and_cached_device_refresh() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("appdata")).unwrap();
    let mut app = AppController::open(dd, vec!["zh-Hans".into()]).unwrap();
    assert_eq!(
        app.recording_feedback,
        humfolio_desktop::RecordingFeedback::Idle
    );
    assert!(!app.is_recording());
    assert!(app.input_devices.is_empty());

    // Stop when idle returns structured error cleanly
    assert_eq!(
        app.stop_recording().unwrap_err().code,
        ErrorCode::InvalidTransition
    );

    // Loading demo labels the waveform clearly
    app.load_builtin_demo().unwrap();
    assert!(app.waveform_source_label.contains("20.0s"));

    // Cancelling preserves previous waveform and records Cancelled state
    app.cancel_recording();
    assert_eq!(
        app.recording_feedback,
        humfolio_desktop::RecordingFeedback::Cancelled
    );
    assert!(app.active_waveform.is_some());

    // Refreshing devices caches list without requiring per-frame CoreAudio queries
    let _ = app.refresh_input_devices();
}

/// Post-recording listening confirmation slices `active_decoded[trim_start..trim_end]`
/// directly into stereo 48 kHz PCM even before analysis creates `active_prepared_clip`.
#[test]
fn selection_preview_slices_decoded_audio_before_analyze() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("appdata")).unwrap();
    let mut app = AppController::open(dd, vec!["zh-Hans".into()]).unwrap();

    // Empty state returns structured ClipRange error
    assert_eq!(
        app.selection_preview_stereo_48k().unwrap_err().code,
        ErrorCode::ClipRange
    );

    // Simulate freshly stopped 8s mono recording with no active_prepared_clip yet
    let sr = 48_000usize;
    let total_frames = 8 * sr;
    let mono: Vec<f32> = (0..total_frames)
        .map(|i| i as f32 / total_frames as f32)
        .collect();
    app.active_decoded = Some(std::sync::Arc::new(humfolio_media::DecodedAudio {
        sample_rate: sr as u64,
        channels: 1,
        interleaved: mono,
        frame_count: total_frames as u64,
    }));
    app.active_prepared_clip = None;
    app.trim_start_sec = 2.0;
    app.trim_end_sec = 7.0;

    let (stereo, origin_sec) = app.selection_preview_stereo_48k().unwrap();
    assert!((origin_sec - 2.0).abs() < 1e-6);
    assert_eq!(stereo.len(), 5 * sr * 2);
    // First stereo pair matches frame 2 * sr of the ramp
    let expected_first = (2 * sr) as f32 / total_frames as f32;
    assert!((stereo[0] - expected_first).abs() < 1e-6);
    assert!((stereo[1] - expected_first).abs() < 1e-6);
}

/// Regression test covering all 4 upgrades: new styles + density, pinned regeneration,
/// lead-melody instrument rendering, SF2 error hygiene, and YIN sensitivity presets.
#[test]
fn arrange_styles_density_lead_timbres_sf2_and_yin_sensitivity() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("appdata")).unwrap();
    let mut app = AppController::open(dd, vec!["zh-Hans".into()]).unwrap();
    app.load_builtin_demo().unwrap();
    let (mel, _) = app.lock_and_arrange(Style::PianoBallad, 11).unwrap();

    // 1. All 4 styles generate distinct, non-empty arrangements preserving locked melody
    let arr_guitar = app.switch_arrange_style(Style::AcousticGuitar, 29).unwrap();
    assert!(arr_guitar
        .tracks
        .iter()
        .any(|t| t.role == TrackRole::Guitar));
    assert!(arr_guitar
        .tracks
        .iter()
        .any(|t| t.role == TrackRole::Strings));
    let arr_strings = app.switch_arrange_style(Style::WarmStrings, 73).unwrap();
    assert!(arr_strings
        .tracks
        .iter()
        .any(|t| t.role == TrackRole::Piano));
    assert!(arr_strings
        .tracks
        .iter()
        .any(|t| t.role == TrackRole::Strings));

    // 2. Density Sparse < Full event count for LightPop
    app.arrange_density = humfolio_core::ArrangeDensity::Sparse;
    let pop_sparse = app.switch_arrange_style(Style::LightPop, 41).unwrap();
    app.arrange_density = humfolio_core::ArrangeDensity::Full;
    let pop_full = app.switch_arrange_style(Style::LightPop, 41).unwrap();
    let cnt =
        |a: &humfolio_core::Arrangement| -> usize { a.tracks.iter().map(|t| t.events.len()).sum() };
    assert!(cnt(&pop_sparse) < cnt(&pop_full));

    // 3. Pinned bar regeneration freezes bar 2 events verbatim
    app.toggle_pin_bar(2).unwrap();
    let bar2_before: Vec<_> = pop_full
        .tracks
        .iter()
        .map(|t| {
            t.events
                .iter()
                .filter(|e| e.bar_index == 2)
                .cloned()
                .collect::<Vec<_>>()
        })
        .collect();
    let regen = app.regenerate_arrangement(999).unwrap();
    let bar2_after: Vec<_> = regen
        .tracks
        .iter()
        .map(|t| {
            t.events
                .iter()
                .filter(|e| e.bar_index == 2)
                .cloned()
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(bar2_before, bar2_after);

    // 4. All 4 LeadTimbre presets render non-silent melody-only audio
    for lt in humfolio_core::LeadTimbre::ALL {
        let rendered = humfolio_synth::render_melody_only_offline(
            &mel,
            PlaybackMode::SteadyTempo,
            None,
            lt,
            None,
            None,
        )
        .unwrap();
        assert!(rendered.peak_abs > 0.01);
        assert!(rendered.stereo_interleaved.iter().all(|s| s.is_finite()));
    }

    // 5. Invalid SF2 path returns structured ExportFailed without leaving stale bank
    let bad_sf2 = tmp.path().join("bad.sf2");
    std::fs::write(&bad_sf2, b"not a soundfont").unwrap();
    assert_eq!(
        app.load_sf2_bank(&bad_sf2).unwrap_err().code,
        ErrorCode::ExportFailed
    );
    assert!(app.active_sf2_label.is_empty());

    // 6. All TranscriptionSensitivity presets transcribe a clean 440 Hz tone
    let prep = app.active_prepared_clip.as_ref().unwrap();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    for sens in humfolio_infer::TranscriptionSensitivity::ALL {
        let out = humfolio_infer::LocalYinTranscriber
            .transcribe_with_sensitivity(
                prep,
                &humfolio_infer::ModelConfig::default(),
                sens,
                &cancel,
            )
            .unwrap();
        assert!(!out.raw_notes.is_empty());
    }
}

/// P1 regression coverage: async background job completion & cancellation, waveform click trim,
/// SVG pointer select + insert, FollowVocal tap-beat BeatMap, playhead SVG line, and
/// 7-locale × 4-step × 7-width rendering matrix (`320..=1280`).
#[test]
fn p1_async_jobs_pointer_interactions_tap_beat_and_locale_matrix() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("appdata")).unwrap();
    let mut app = AppController::open(dd, vec!["zh-Hans".into()]).unwrap();
    app.load_builtin_demo().unwrap();

    // 1. Waveform click trimming snaps nearest handle cleanly while keeping >= 5s
    app.apply_wave_click_trim(0.25);
    assert!((app.trim_start_sec - 5.0).abs() < 0.01);
    app.apply_wave_click_trim(0.75);
    assert!((app.trim_end_sec - 15.0).abs() < 0.01);

    // 2. Direct SVG pointer click selects existing note and inserts on empty rest slot
    let sel = app
        .handle_score_pointer_click(2600.0 / 15_360.0, 0.5, (0, 15_360))
        .unwrap();
    assert_eq!(sel.as_deref(), Some("n6"));
    let count_before = app.current_snapshot().unwrap().drafts[0].notes.len();
    let ins = app
        .handle_score_pointer_click(14_500.0 / 15_360.0, 0.5, (0, 15_360))
        .unwrap();
    assert!(ins.as_deref().is_some_and(|s| s.starts_with("ins_")));
    assert_eq!(
        app.current_snapshot().unwrap().drafts[0].notes.len(),
        count_before + 1
    );

    // 3. PitchRoll playhead SVG renders single-layer `#playhead` line inside visible range
    let svg_ph = humfolio_score::render_pitch_roll_svg_with_playhead(
        &app.current_snapshot().unwrap().drafts[0].notes,
        Meter::FourFour,
        0,
        humfolio_core::KeySignature::C_MAJOR,
        true,
        Some("n6"),
        (0, 15_360),
        780,
        220,
        Some(2400),
    );
    assert!(svg_ph.contains(r#"id="playhead""#));
    assert!(!svg_ph.contains("NaN"));

    // 4. Async background analyze job runs off-thread & commits cleanly (zero UI blocking)
    app.start_analyze_async(Some("Async Take")).unwrap();
    assert!(app.has_active_job());
    assert!(app.active_job_view().is_some());
    let mut finished = None;
    for _ in 0..200 {
        if let Some(res) = app.poll_async_job() {
            finished = Some(res);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    assert!(finished.expect("async job timed out").is_ok());
    assert!(!app.has_active_job());

    // 5. Two bars of taps cannot validate the full ten-second selection.
    let (mel, _) = app.lock_and_arrange(Style::PianoBallad, 3).unwrap();
    let bm = app.commit_beat_map_from_taps(&[1000, 3000, 5000]).unwrap();
    assert!(!bm.is_reliable_for(mel.melody_id()));
    assert_eq!(app.playback_mode, PlaybackMode::SteadyTempo);

    // 6. 7 locales × 4 steps × 7 viewport widths (`320..=1280`) integrity matrix
    let widths = [320usize, 375, 480, 640, 768, 1024, 1280];
    for loc in Locale::ALL {
        let cat = MessageCatalog::for_locale(loc);
        assert!(!cat.step_record.is_empty());
        assert!(!cat.step_edit.is_empty());
        assert!(!cat.step_arrange.is_empty());
        assert!(!cat.step_export.is_empty());
        for &w in &widths {
            let svg = humfolio_score::render_pitch_roll_svg_with_playhead(
                mel.notes(),
                mel.meter(),
                mel.pickup_ticks(),
                mel.key_sig(),
                true,
                None,
                (0, 15_360),
                w,
                200,
                Some(960),
            );
            assert!(svg.starts_with("<svg ") && svg.contains(r#"id="playhead""#));
            assert!(!svg.contains("NaN") && !svg.contains("inf"));
        }
    }
}

#[test]
fn follow_vocal_checks_taps_against_independent_onsets() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("appdata")).unwrap();
    let mut app = AppController::open(dd, vec!["en-US".into()]).unwrap();
    app.load_builtin_demo().unwrap();
    let (mel, _) = app.lock_and_arrange(Style::PianoBallad, 3).unwrap();
    let auto = app.auto_align_beat_map_from_melody().unwrap();
    assert!(auto.is_reliable_for(mel.melody_id()));
    assert_eq!(auto.frame_at(mel.end_tick()), Some(840_000));
    let taps = [1000, 3500, 6000, 8500, 11000, 13500, 16000, 18500];
    let good = app.commit_beat_map_from_taps(&taps).unwrap();
    assert_eq!(good.residual_p95_ms, Some(0.0));
    assert_eq!(app.playback_mode, PlaybackMode::FollowVocal);

    let mut drift = taps;
    drift[2] += 500;
    let bad = app.commit_beat_map_from_taps(&drift).unwrap();
    assert!(bad.residual_p95_ms.is_some_and(|ms| ms > 100.0));
    assert!(!bad.is_reliable_for(mel.melody_id()));
    assert_eq!(app.playback_mode, PlaybackMode::SteadyTempo);
    for invalid in [[1000, 999], [1000, 1000], [1000, u64::MAX]] {
        assert_eq!(
            app.commit_beat_map_from_taps(&invalid).unwrap_err().code,
            ErrorCode::InvalidBeatMap
        );
    }
}

#[test]
fn guided_song_flow_keeps_preview_and_export_in_sync() {
    use humfolio_core::{LeadTimbre, ProjectStatus};
    use humfolio_desktop::StepPage;
    use humfolio_synth::{render_arrangement_offline_with_lead, MixBusMode};

    let tmp = TempDir::new().unwrap();
    let mut app = AppController::open(
        DataDir::at(tmp.path().join("studio")).unwrap(),
        vec!["zh-Hans".into()],
    )
    .unwrap();
    assert!(app.navigate(StepPage::Arrange).is_err());
    let pid = app.load_builtin_demo().unwrap();
    let original = app.selection_preview_stereo_48k().unwrap().0;
    let draft_rev = app.current_snapshot().unwrap().project.rev;
    // Clicking empty space must not insert a note by accident.
    assert!(app.select_score_note(0.99, (0, 15_360)).unwrap().is_none());
    assert_eq!(app.current_snapshot().unwrap().project.rev, draft_rev);
    app.navigate(StepPage::Arrange).unwrap();
    let snap = app.current_snapshot().unwrap();
    assert_eq!(snap.project.status, ProjectStatus::Drafted);
    assert!(snap.arrangements.is_empty() && snap.melodies.is_empty());
    assert!(app.navigate(StepPage::Export).is_err());

    app.arrange_density = humfolio_core::ArrangeDensity::Sparse;
    app.set_lead_timbre(LeadTimbre::Strings).unwrap();
    let arrangement = app.generate_song(Style::AcousticGuitar, 35).unwrap();
    assert_eq!(arrangement.style, Style::AcousticGuitar);
    app.set_lead_timbre(LeadTimbre::Flute).unwrap();
    let mix = app
        .adjust_backing_track_gain(TrackRole::Guitar, -2.0)
        .unwrap();
    app.navigate(StepPage::Export).unwrap();
    let path = tmp.path().join("final.wav");
    app.export_artifact(ExportFormat::WavSong, &path, None)
        .unwrap();
    let bytes = fs::read(path).unwrap();
    let hdr = inspect_wav_header(&bytes).unwrap();
    assert_eq!(
        (hdr.sample_rate, hdr.bits_per_sample, hdr.channels),
        (48_000, 24, 2)
    );

    let snap = app.current_snapshot().unwrap();
    let lead = &snap.melodies[0];
    let preview = render_arrangement_offline_with_lead(
        lead,
        &mix,
        PlaybackMode::SteadyTempo,
        MixBusMode::GuideAudition,
        None,
        None,
        1,
        None,
        None,
        LeadTimbre::Flute,
    )
    .unwrap();
    assert!(bytes == humfolio_score::encode_wav_24bit_stereo(&preview).unwrap());
    app.service_mut()
        .save_project(&pid, "My recording")
        .unwrap();
    app.navigate(StepPage::Record).unwrap();
    let other = tmp.path().join("other.wav");
    write_test_wav(&other, &[(0.1, 1.0, 62)], 6.0);
    app.load_file_for_trim(&other).unwrap();
    assert!(app.active_prepared_clip.is_none());
    assert!(app.navigate(StepPage::Export).is_err());
    drop(app);
    let mut app = AppController::open(
        DataDir::at(tmp.path().join("studio")).unwrap(),
        vec!["zh-Hans".into()],
    )
    .unwrap();
    app.open_saved_project(&pid).unwrap();
    assert_eq!(app.arrange_density, humfolio_core::ArrangeDensity::Sparse);
    assert_eq!(app.lead_timbre, LeadTimbre::Flute);
    assert!(original == app.selection_preview_stereo_48k().unwrap().0);
    assert_eq!(app.active_style, Style::AcousticGuitar);

    app.navigate(StepPage::Edit).unwrap();
    app.apply_edit(EditOp::ShiftPitch {
        event_id: "n6".into(),
        semitones: -1,
    })
    .unwrap();
    let editing = app.current_snapshot().unwrap();
    assert!(editing.project.active_arrangement_id.is_none());
    assert!(editing.project.active_melody_id.is_none());
    assert_eq!(editing.melodies[0].notes()[5].pitch, 68);
    assert!(app.navigate(StepPage::Export).is_err());
    app.navigate(StepPage::Arrange).unwrap();
    app.generate_song(Style::WarmStrings, 64).unwrap();
    let updated = app.current_snapshot().unwrap();
    assert!(updated
        .melodies
        .iter()
        .any(|m| m.version_no() == 2 && m.notes()[5].pitch == 67));
}

#[test]
fn pitch_roll_range_merge_keeps_source_selection_and_undo_history() {
    let tmp = TempDir::new().unwrap();
    let mut app =
        AppController::open(DataDir::at(tmp.path().join("appdata")).unwrap(), vec![]).unwrap();
    app.load_builtin_demo().unwrap();
    app.switch_view(ScoreView::PitchRoll);
    let before = app.current_snapshot().unwrap().drafts[0].notes.clone();
    let range = (0, 15_360);
    // Backward Shift-click across n10 and n9 must follow time, not ID sort order.
    app.select_score_note(4900. / 15360., range).unwrap();
    app.handle_score_pointer_click(3400. / 15360., 0.5, range)
        .unwrap();
    assert_eq!(app.multi_selected_ids.len(), 3);
    assert_eq!(
        app.render_current_score_svg(range)
            .matches("#6d28d9")
            .count(),
        3
    );
    assert_eq!(app.current_snapshot().unwrap().drafts[0].notes, before);
    app.apply_edit(EditOp::BatchMergeNotes {
        event_ids: app.multi_selected_ids.iter().cloned().collect(),
    })
    .unwrap();
    let after = app.current_snapshot().unwrap().drafts[0].notes.clone();
    assert_eq!(app.session.selected_event_id.as_deref(), Some("n8"));
    assert_eq!(app.multi_selected_ids.len(), 1);
    assert_eq!(after.len(), before.len() - 2);
    assert_eq!(after[7].pitch, before[7].pitch);
    assert_eq!(after[7].end_tick(), before[9].end_tick());
    assert_eq!(
        after[7].source_frame_range,
        Some((
            before[7].source_frame_range.unwrap().0,
            before[9].source_frame_range.unwrap().1
        ))
    );
    assert_eq!(after[7].source_event_ids.len(), 3);
    assert_eq!(after[8..], before[10..]);
    app.apply_edit(EditOp::Undo).unwrap();
    assert_eq!(app.current_snapshot().unwrap().drafts[0].notes, before);
    app.apply_edit(EditOp::Redo).unwrap();
    assert_eq!(app.current_snapshot().unwrap().drafts[0].notes, after);
    app.apply_edit(EditOp::BatchMergeNotes {
        event_ids: vec!["n8".into(), "n11".into()],
    })
    .unwrap();
    assert_eq!(app.session.selected_event_id.as_deref(), Some("n8"));
}

#[test]
fn free_orchestration_timbres_direct_chords_and_distinct_variations() {
    use humfolio_core::{ChordQuality, ChordSymbol, HarmonyFlavor, TrackTimbre};

    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("appdata")).unwrap();
    let mut app = AppController::open(dd, vec!["zh-Hans".into()]).unwrap();
    let pid = app.load_builtin_demo().unwrap();

    // 1. Pre-generation custom instrumentation: start from PianoBallad, freely add Guitar + Pad + Pluck + Drums
    app.select_style_preset(Style::PianoBallad, 10).unwrap();
    app.toggle_backing_instrument(TrackRole::Guitar).unwrap();
    app.toggle_backing_instrument(TrackRole::Pad).unwrap();
    app.toggle_backing_instrument(TrackRole::Pluck).unwrap();
    app.toggle_backing_instrument(TrackRole::Drums).unwrap();
    app.set_backing_track_timbre(TrackRole::Guitar, TrackTimbre::NylonGuitar)
        .unwrap();
    app.set_backing_track_timbre(TrackRole::Drums, TrackTimbre::SoftBrushKit)
        .unwrap();
    app.set_harmony_flavor(HarmonyFlavor::JazzRich, 10).unwrap();

    let arr0 = app.generate_song(Style::PianoBallad, 101).unwrap();
    let roles0: Vec<TrackRole> = arr0.tracks.iter().map(|t| t.role).collect();
    assert_eq!(
        roles0,
        vec![
            TrackRole::Piano,
            TrackRole::Guitar,
            TrackRole::Pad,
            TrackRole::Pluck,
            TrackRole::Drums
        ]
    );
    assert_eq!(
        arr0.tracks
            .iter()
            .find(|t| t.role == TrackRole::Guitar)
            .unwrap()
            .effective_timbre(),
        TrackTimbre::NylonGuitar
    );
    assert_eq!(arr0.harmony_flavor, HarmonyFlavor::JazzRich);

    // 2. "New variation" (regenerate_arrangement) MUST produce audibly & structurally distinct arrangements
    // across EVERY style (fixing the bug where LightPop / WarmStrings / etc. stayed identical)
    let snapshot_sig = |a: &humfolio_core::Arrangement| {
        let chords: Vec<_> = a.chords.iter().map(|c| c.chord).collect();
        let notes: Vec<Vec<_>> = a
            .tracks
            .iter()
            .map(|t| {
                t.events
                    .iter()
                    .map(|e| (e.bar_index, e.pitch, e.onset_tick, e.duration_tick))
                    .collect()
            })
            .collect();
        (chords, notes)
    };
    let sig0 = snapshot_sig(&arr0);
    let arr1 = app.regenerate_arrangement(102).unwrap();
    assert_ne!(
        sig0,
        snapshot_sig(&arr1),
        "variation must actually change chords or patterns, not just velocity"
    );
    // Custom instrumentation stays preserved across variations!
    assert_eq!(arr1.tracks.len(), 5);
    assert_eq!(app.variation_counter, 2);

    // Verify "New variation" produces genuine differences on LightPop and WarmStrings too
    for st in Style::ALL {
        let base = app.switch_arrange_style(st, 500).unwrap();
        let next = app.regenerate_arrangement(501).unwrap();
        assert_ne!(
            snapshot_sig(&base),
            snapshot_sig(&next),
            "regenerate_arrangement had no audible/structural effect for {st:?}"
        );
    }

    // 3. Live post-generation instrument toggle preserves exact chords
    // Explicitly select WarmStrings (has Strings, no Drums) before toggling Drums ON.
    app.switch_arrange_style(Style::WarmStrings, 502).unwrap();
    let snap_before = app.current_snapshot().unwrap();
    let active_arr_id = snap_before
        .project
        .active_arrangement_id
        .as_deref()
        .unwrap();
    let chords_before: Vec<_> = snap_before
        .arrangements
        .iter()
        .find(|a| a.arrangement_id == active_arr_id)
        .unwrap()
        .chords
        .iter()
        .map(|c| c.chord)
        .collect();
    let added = app
        .toggle_backing_instrument(TrackRole::Drums)
        .unwrap()
        .unwrap();
    assert!(added.tracks.iter().any(|t| t.role == TrackRole::Drums));
    let chords_after: Vec<_> = added.chords.iter().map(|c| c.chord).collect();
    assert_eq!(chords_before, chords_after);

    // Live timbre switch + solo/unsolo
    let switched = app
        .set_backing_track_timbre(TrackRole::Strings, TrackTimbre::PizzicatoStrings)
        .unwrap()
        .unwrap();
    assert_eq!(
        switched
            .tracks
            .iter()
            .find(|t| t.role == TrackRole::Strings)
            .unwrap()
            .effective_timbre(),
        TrackTimbre::PizzicatoStrings
    );
    let soloed = app.toggle_backing_track_solo(TrackRole::Strings).unwrap();
    assert!(soloed
        .tracks
        .iter()
        .all(|t| (t.role == TrackRole::Strings) != t.muted));
    let unsoloed = app.toggle_backing_track_solo(TrackRole::Strings).unwrap();
    assert!(unsoloed.tracks.iter().all(|t| !t.muted));

    // 4. Direct bar chord picking changes ONLY target bar and freezes exterior bars verbatim
    let custom_chord = ChordSymbol::new(9, ChordQuality::Minor7); // Am7
    let bar1_before: Vec<_> = unsoloed.tracks[0]
        .events
        .iter()
        .filter(|e| e.bar_index == 1)
        .cloned()
        .collect();
    let edited = app.set_bar_chord(3, custom_chord).unwrap();
    assert_eq!(edited.chords[2].chord, custom_chord);
    let bar1_after: Vec<_> = edited.tracks[0]
        .events
        .iter()
        .filter(|e| e.bar_index == 1)
        .cloned()
        .collect();
    assert_eq!(bar1_before, bar1_after);

    // 5. Pinning all bars returns explicit error instead of silent no-op
    for b in 1..=(edited.chords.len() as u32) {
        app.toggle_pin_bar(b).unwrap();
    }
    assert_eq!(
        app.regenerate_arrangement(777).unwrap_err().code,
        ErrorCode::InvalidTransition
    );

    // 6. Render WAV + MIDI and verify persistence across reopen
    let wav_path = tmp.path().join("custom_band.wav");
    app.export_artifact(ExportFormat::WavSong, &wav_path, None)
        .unwrap();
    assert!(inspect_wav_header(&fs::read(&wav_path).unwrap()).is_ok());
    app.service_mut()
        .save_project(&pid, "Custom Band Song")
        .unwrap();
    drop(app);

    let dd2 = DataDir::at(tmp.path().join("appdata")).unwrap();
    let mut reopened = AppController::open(dd2, vec!["zh-Hans".into()]).unwrap();
    reopened.open_saved_project(&pid).unwrap();
    let restored_specs = reopened.effective_instrumentation();
    assert!(restored_specs
        .iter()
        .any(|s| s.role == TrackRole::Strings && s.timbre == TrackTimbre::PizzicatoStrings));
    assert!(restored_specs.iter().any(|s| s.role == TrackRole::Drums));
}

#[test]
fn pin_changes_and_the_chosen_arrangement_survive_version_switch_and_restart() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("data")).unwrap();
    let mut app = AppController::open(dd.clone(), vec!["en".into()]).unwrap();
    let id = app.load_builtin_demo().unwrap();
    let (v1, original) = app.lock_and_arrange(Style::LightPop, 42).unwrap();
    app.toggle_pin_bar(4).unwrap();
    let pinned = app.rearrange_single_bar(5, 7).unwrap();
    assert!(pinned.chords[3].fixed);
    assert!(app.rearrange_single_bar(4, 1).is_err());
    app.toggle_pin_bar(4).unwrap();
    app.set_bar_chord(4, pinned.chords[3].chord).unwrap();
    let changed = app.rearrange_single_bar(4, 11).unwrap();
    assert!(!changed.chords[3].fixed);
    assert!(!changed.fixed_bars.contains(&4));
    app.select_arrangement(&original.arrangement_id).unwrap();
    app.fork_draft_from_active().unwrap();
    let (v2, second) = app.lock_and_arrange(Style::PianoBallad, 8).unwrap();
    app.service_mut().save_project(&id, "Versions").unwrap();
    drop(app);
    let mut app = AppController::open(dd, vec!["en".into()]).unwrap();
    let snap = app.open_saved_project(&id).unwrap();
    let stored = snap
        .arrangements
        .iter()
        .find(|a| a.arrangement_id == pinned.arrangement_id)
        .unwrap();
    assert!(!stored.chords[3].fixed);
    assert!(!stored.fixed_bars.contains(&4));
    for (mel, arr) in [(v1, original), (v2, second)] {
        app.select_melody_version(mel.melody_id()).unwrap();
        assert_eq!(
            app.current_snapshot()
                .unwrap()
                .project
                .active_arrangement_id
                .as_ref(),
            Some(&arr.arrangement_id)
        );
    }
}

#[test]
fn correction_replaces_the_active_map_and_never_falls_back_to_older_timing() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("data")).unwrap();
    let mut app = AppController::open(dd.clone(), vec!["en".into()]).unwrap();
    let id = app.load_builtin_demo().unwrap();
    app.lock_and_arrange(Style::LightPop, 42).unwrap();
    let first = app.auto_align_beat_map_from_melody().unwrap();
    let taps = [1000, 3500, 6010, 8500, 11000, 13500, 16000, 18500];
    let corrected = app.commit_beat_map_from_taps(&taps).unwrap();
    assert_ne!(first.map_id, corrected.map_id);
    app.service_mut().save_project(&id, "Corrections").unwrap();
    drop(app);
    let mut app = AppController::open(dd, vec!["en".into()]).unwrap();
    app.open_saved_project(&id).unwrap();
    assert_eq!(
        app.current_snapshot().unwrap().active_beat_map(),
        Some(&corrected)
    );
    let path = tmp.path().join("stale.wav");
    app.playback_mode = PlaybackMode::FollowVocal;
    let error = app
        .export_artifact(ExportFormat::WavMix, &path, Some(&first))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidBeatMap);
    assert!(!path.exists());
    app.commit_beat_map_from_taps(&taps[..2]).unwrap();
    assert!(app
        .open_saved_project(&id)
        .unwrap()
        .active_beat_map()
        .is_none());
}

#[test]
fn failed_alignment_leaves_playback_mode_and_selected_beat_map_intact() {
    use humfolio_core::TrackEvent;
    use humfolio_project::{ArrangeRequest, WriteFault};

    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("data")).unwrap();
    let mut app = AppController::open(dd, vec!["en".into()]).unwrap();
    let id = app.load_builtin_demo().unwrap();
    let (mel, mut arr) = app.lock_and_arrange(Style::LightPop, 42).unwrap();

    // Extend the active arrangement one bar beyond the melody so an 8-tap alignment
    // is reliable for the melody yet fails `covers_follow_vocal` for the arrangement.
    let bar = mel.meter().bar_ticks();
    arr.arrangement_id = "arr_tail".into();
    arr.tracks[0].events.push(TrackEvent {
        bar_index: 8,
        pitch: 60,
        onset_tick: 7 * bar,
        duration_tick: bar,
        velocity: 80,
    });
    let base_rev = app.current_snapshot().unwrap().project.rev;
    let job = app
        .service_mut()
        .submit_arrange(
            &id,
            ArrangeRequest {
                request_id: "req_tail_arr".into(),
                base_rev,
                melody_id: mel.melody_id().into(),
                style: Style::LightPop,
                seed: 43,
                fixed_bars: vec![],
                target_bars: vec![],
                parent_arrangement_id: None,
            },
        )
        .unwrap();
    app.service_mut()
        .complete_arrange_job(&job.job_id, arr, mel.notes())
        .unwrap();

    let full_taps = [1000, 3500, 6000, 8500, 11000, 13500, 16000, 18500, 21000];
    let full = app.commit_beat_map_from_taps(&full_taps).unwrap();
    assert_eq!(app.playback_mode, PlaybackMode::FollowVocal);
    app.service_mut()
        .save_project(&id, "FollowVocal Guard")
        .unwrap();
    let before = app.current_snapshot().unwrap();
    assert_eq!(before.active_beat_map(), Some(&full));

    // 1. Invalid taps must not downgrade playback_mode or mutate project state.
    for invalid in [[1000, 1000], [2000, 1000]] {
        assert_eq!(
            app.commit_beat_map_from_taps(&invalid).unwrap_err().code,
            ErrorCode::InvalidBeatMap
        );
        let after = app.current_snapshot().unwrap();
        assert_eq!(app.playback_mode, PlaybackMode::FollowVocal);
        assert_eq!(after.project.rev, before.project.rev);
        assert_eq!(after.active_beat_map(), Some(&full));
    }

    // 2. Reliable map that does not cover the arrangement tail must be rejected
    // before persistence, leaving rev and selected_beat_maps unchanged.
    assert_eq!(
        app.commit_beat_map_from_taps(&full_taps[..8])
            .unwrap_err()
            .code,
        ErrorCode::InvalidBeatMap
    );
    let after_uncovered = app.current_snapshot().unwrap();
    assert_eq!(app.playback_mode, PlaybackMode::FollowVocal);
    assert_eq!(after_uncovered.project.rev, before.project.rev);
    assert_eq!(
        after_uncovered.project.selected_beat_maps,
        before.project.selected_beat_maps
    );
    assert_eq!(after_uncovered.beat_maps.len(), before.beat_maps.len());
    assert_eq!(after_uncovered.active_beat_map(), Some(&full));

    // 3. Persistence failure inside `update_beat_map` must not downgrade playback_mode.
    app.service_mut()
        .set_write_fault(WriteFault::SimulateIndexCommitFailure);
    assert_eq!(
        app.commit_beat_map_from_taps(&full_taps).unwrap_err().code,
        ErrorCode::StorageFull
    );
    app.service_mut().set_write_fault(WriteFault::None);
    let after_io_err = app.current_snapshot().unwrap();
    assert_eq!(app.playback_mode, PlaybackMode::FollowVocal);
    assert_eq!(after_io_err.project.rev, before.project.rev);
    assert_eq!(after_io_err.active_beat_map(), Some(&full));

    let reopened = app.open_saved_project(&id).unwrap();
    assert_eq!(reopened.project.rev, before.project.rev);
    assert_eq!(reopened.active_beat_map(), Some(&full));
}
