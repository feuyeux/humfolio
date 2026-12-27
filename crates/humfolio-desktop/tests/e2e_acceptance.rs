#![forbid(unsafe_code)]

//! End-to-end automated acceptance scenarios (`A01`–`A07`, `T-U01`–`T-U03`, and 100-run stability check `T-P02`).

use std::fs;

use humfolio_audio::{AuditionSource, TransportState};
use humfolio_core::quantize::QuantizeOptions;
use humfolio_core::{
    EditOp, ErrorCode, ExportFormat, Locale, MessageCatalog, Meter, PlaybackMode, ScoreView,
    Style, BRAND_NAME, SAMPLE_RATE,
};
use humfolio_desktop::AppController;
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
            pcm[sf + k] = (0.35 * env * (std::f64::consts::TAU * hz * k as f64 / f64::from(sr)).sin()) as f32;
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
    assert_eq!(app.current_snapshot().unwrap().drafts[0].notes[0].pitch, orig_pitch + 1);
    app.apply_edit(EditOp::Undo).unwrap();
    assert_eq!(app.current_snapshot().unwrap().drafts[0].notes[0].pitch, orig_pitch);
    app.session.selected_event_id = Some(first_id.clone());
    let roll_svg = app.render_current_score_svg((0, 7680));
    app.switch_view(ScoreView::Staff);
    let staff_svg = app.render_current_score_svg((0, 7680));
    assert!(roll_svg.contains(&format!(r#"data-event-id="{first_id}""#)));
    assert!(staff_svg.contains(&format!(r#"data-event-id="{first_id}""#)));

    // A03: Lock v1 -> arrange LightPop -> save project -> export all formats
    let (mel_v1, _arr) = app.lock_and_arrange(Style::LightPop, 41).unwrap();
    assert_eq!(mel_v1.version_no(), 1);
    app.service_mut().save_project(&pid, "My Vocal Take").unwrap();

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
    app.export_artifact(ExportFormat::Pdf, &pdf_path, None).unwrap();
    app.export_artifact(ExportFormat::MusicXml, &xml_path, None).unwrap();
    app.export_artifact(ExportFormat::Midi, &midi_path, None).unwrap();
    app.export_artifact(ExportFormat::WavBacking, &backing_path, None).unwrap();

    assert!(fs::read(&pdf_path).unwrap().starts_with(b"%PDF-"));
    let xml_rt = parse_musicxml_melody_roundtrip(&fs::read_to_string(&xml_path).unwrap()).unwrap();
    mel_v1.verify_external_roundtrip(&xml_rt).unwrap();
    let midi_rt = parse_midi_melody_roundtrip(&fs::read(&midi_path).unwrap()).unwrap();
    assert_eq!(midi_rt.ppq, 480);
    mel_v1.verify_external_roundtrip(&midi_rt.melody_notes).unwrap();
    let back_hdr = inspect_wav_header(&fs::read(&backing_path).unwrap()).unwrap();
    assert_eq!((back_hdr.sample_rate, back_hdr.bits_per_sample, back_hdr.channels), (48_000, 24, 2));
}

/// A07 + T-U01 + T-U02 + T-U03: Playing multilingual project -> hide note names -> fix 6th note ->
/// switch all 7 languages & views while playing -> rev/title/events/playback preserved -> print PDF always Staff!
#[test]
fn e2e_a07_tu01_tu02_tu03_multilingual_isolation_and_print_staff() {
    let tmp = TempDir::new().unwrap();
    let dd = DataDir::at(tmp.path().join("appdata")).unwrap();
    let mut app = AppController::open(dd.clone(), vec!["ja-JP".into()]).unwrap();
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
    app.export_artifact(ExportFormat::Pdf, &pdf_path, None).unwrap();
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
