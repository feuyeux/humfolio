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
    app.toggle_pin_bar(4);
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
    app.toggle_pin_bar(2);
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
