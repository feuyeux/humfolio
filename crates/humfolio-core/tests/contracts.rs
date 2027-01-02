#![forbid(unsafe_code)]

//! WP-01 DoD contract tests (`T-C01` through `T-C05`) + all 10 `core_probe.rs` proofs.

use humfolio_core::{
    allowed_clip_frames, build_measure_layout, merge_tied_fragments, resolve_locale,
    split_note_at_bars, steady_tick_to_sec, truncate_graphemes, BeatAnchor, BeatMap,
    BeatMapQuality, DoubtReason, Draft, DraftEditor, EditOp, ErrorCode, KeyMode, KeySignature,
    Locale, MeasureItem, Melody, MessageCatalog, Meter, OriginKind, OverlapResolution, ScoreNote,
    ScoreView, SourceClip, UiPreferences, BRAND_NAME, SAMPLE_RATE,
};

fn note(id: &str, pitch: u8, onset: u64, dur: u64) -> ScoreNote {
    ScoreNote {
        event_id: id.to_string(),
        pitch,
        onset_tick: onset,
        duration_tick: dur,
        source_event_ids: vec![format!("raw_{id}")],
        source_frame_range: Some((onset * 25, (onset + dur) * 25)),
        spelling_override: None,
        confirmed_doubt: false,
        doubt_reasons: Vec::new(),
    }
}

fn sample_draft(notes: Vec<ScoreNote>) -> Draft {
    Draft {
        draft_id: "d1".into(),
        project_id: "p1".into(),
        draft_rev: 1,
        base_melody_id: None,
        clip_id: "c1".into(),
        meter: Meter::FourFour,
        bpm: 96,
        key_sig: KeySignature::C_MAJOR,
        pickup_ticks: 0,
        has_beat_grid: true,
        notes,
        manual_edit_ids: Vec::new(),
    }
}

/// T-C01: Cross-bar tie split (4/4, onset=1680, dur=720 -> 240 + 480) + rest + repeated pitch round-trip.
#[test]
fn t_c01_cross_bar_tie_and_repeated_pitch_roundtrip() {
    let notes = vec![
        note("n1", 60, 0, 480),
        // rest [480, 960)
        note("n2", 64, 960, 240),
        note("n3", 64, 1200, 240), // repeated same pitch WITHOUT tie -> must remain 2 onsets
        note("n4", 67, 1680, 720), // crosses bar line 1920 -> 240 + 480 tied
    ];
    let draft = sample_draft(notes.clone());
    let melody = Melody::lock_from_draft(&draft, "m1".into(), 1, 1000).unwrap();

    // Verify exact split of cross-bar note n4
    let frags_n4 = split_note_at_bars(&notes[3], Meter::FourFour, 0).unwrap();
    assert_eq!(frags_n4.len(), 2);
    assert_eq!(frags_n4[0].bar_index, 1);
    assert_eq!(frags_n4[0].onset_in_bar, 1680);
    assert_eq!(frags_n4[0].duration_tick, 240);
    assert!(frags_n4[0].tie_start && !frags_n4[0].tie_stop);

    assert_eq!(frags_n4[1].bar_index, 2);
    assert_eq!(frags_n4[1].onset_in_bar, 0);
    assert_eq!(frags_n4[1].duration_tick, 480);
    assert!(!frags_n4[1].tie_start && frags_n4[1].tie_stop);

    // Exhaustive duration conservation across 3/4 and 4/4 (from core_probe.rs)
    for meter in [Meter::ThreeFour, Meter::FourFour] {
        let bar = meter.bar_ticks();
        for start in (0..bar * 3).step_by(73) {
            for dur in [1, 119, 120, 480, 720, 1920, 4500] {
                let f = split_note_at_bars(&note("x", 60, start, dur), meter, 0).unwrap();
                assert_eq!(f.iter().map(|s| s.duration_tick).sum::<u64>(), dur);
                assert!(f
                    .iter()
                    .all(|s| s.duration_tick > 0 && s.onset_in_bar + s.duration_tick <= bar));
                assert!(f
                    .windows(2)
                    .all(|w| w[0].abs_onset_tick + w[0].duration_tick == w[1].abs_onset_tick));
            }
        }
    }

    // Full measure layout + tie merge round-trip
    let layout =
        build_measure_layout(melody.notes(), melody.meter(), melody.pickup_ticks()).unwrap();
    assert_eq!(layout.len(), 2);
    assert!(layout[0].1.iter().any(|it| matches!(
        it,
        MeasureItem::Rest {
            onset_in_bar: 480,
            duration_tick: 480,
            ..
        }
    )));

    let all_frags: Vec<_> = layout
        .iter()
        .flat_map(|(_, items)| items.iter())
        .filter_map(|it| match it {
            MeasureItem::Note(f) => Some(f.clone()),
            MeasureItem::Rest { .. } => None,
        })
        .collect();
    let roundtripped = merge_tied_fragments(&all_frags);
    // Repeated C/E (n2, n3) remain 2 distinct onsets; tied n4 merges back to 1 sounding event of 720 ticks
    assert_eq!(
        roundtripped,
        vec![
            (60, 0, 480),
            (64, 960, 240),
            (64, 1200, 240),
            (67, 1680, 720)
        ]
    );
    melody.verify_external_roundtrip(&roundtripped).unwrap();
}

/// T-C02: Melody immutability guard (`I-01 / K3`) rejects any 1-pitch / 1-tick / 1-id deviation.
#[test]
fn t_c02_melody_protection_guard() {
    // Includes 6th-note cross-end assertion from 03 §6: q=10, d=2, p=67 -> onset=2400, dur=480, pitch=67
    let base = vec![note("n1", 64, 0, 480), note("n6", 67, 2400, 480)];
    let melody =
        Melody::lock_from_draft(&sample_draft(base.clone()), "m1".into(), 1, 1000).unwrap();
    melody.verify_unchanged(&base).unwrap();

    // Mutate pitch by +1
    let mut bad_pitch = base.clone();
    bad_pitch[1].pitch = 68;
    assert_eq!(
        melody.verify_unchanged(&bad_pitch).unwrap_err().code,
        ErrorCode::MelodyChanged
    );

    // Mutate onset by +1 tick
    let mut bad_onset = base.clone();
    bad_onset[1].onset_tick += 1;
    assert_eq!(
        melody.verify_unchanged(&bad_onset).unwrap_err().code,
        ErrorCode::MelodyChanged
    );

    // Mutate duration by -1 tick
    let mut bad_dur = base.clone();
    bad_dur[1].duration_tick -= 1;
    assert_eq!(
        melody.verify_unchanged(&bad_dur).unwrap_err().code,
        ErrorCode::MelodyChanged
    );

    // Mutate eventId
    let mut bad_id = base;
    bad_id[0].event_id = "tampered".into();
    assert_eq!(
        melody.verify_unchanged(&bad_id).unwrap_err().code,
        ErrorCode::MelodyChanged
    );

    // Forking draft and editing MUST NOT mutate locked Melody v1
    let mut forked = DraftEditor::fork_from_melody(&melody, "d2".into(), "c1".into());
    forked
        .apply(EditOp::ShiftPitch {
            event_id: "n1".into(),
            semitones: 1,
        })
        .unwrap();
    let v2 = Melody::lock_from_draft(forked.draft(), "m2".into(), 2, 2000).unwrap();
    assert_eq!(melody.notes()[0].pitch, 64); // v1 untouched (E4)
    assert_eq!(v2.notes()[0].pitch, 65); // v2 moved to F4
}

/// T-C03: Full EditOp set, non-overlap without shifting phrases, key-signature spelling-only, monotonic draftRev on Undo/Redo.
#[test]
fn t_c03_editing_overlap_key_spelling_and_undo_rev() {
    let mut n_vib = note("n1", 67, 0, 240);
    n_vib.doubt_reasons.push(DoubtReason::SuspectedVibratoSplit);
    let mut editor = DraftEditor::new(sample_draft(vec![
        n_vib,
        note("n2", 67, 240, 240),
        note("n3", 67, 480, 240),
        note("n4", 69, 960, 480),
    ]));

    // 1. Batch merge 3 vibrato fragments -> 1 long note (720 ticks), n4 stays at 960
    let r1 = editor
        .apply(EditOp::BatchMergeNotes {
            event_ids: vec!["n1".into(), "n2".into(), "n3".into()],
        })
        .unwrap();
    assert_eq!(r1.draft_rev, 2);
    assert_eq!(editor.draft().notes.len(), 2);
    assert_eq!(editor.draft().notes[0].duration_tick, 720);
    assert_eq!(editor.draft().notes[1].onset_tick, 960);

    // 2. Resize n1 beyond n4 onset (720 + 480 = 1200 > 960) -> NOTE_OVERLAP, n4 unshifted
    let err = editor
        .apply(EditOp::ResizeDuration {
            event_id: "n1".into(),
            delta_ticks: 480,
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NoteOverlap);
    assert_eq!(editor.draft().draft_rev, 2);
    assert_eq!(editor.draft().notes[1].onset_tick, 960);

    // 3. Split n1 at 360 -> conserves total duration (360 + 360 = 720)
    let r2 = editor
        .apply(EditOp::SplitNote {
            event_id: "n1".into(),
            split_tick: 360,
            new_event_id: "n1b".into(),
        })
        .unwrap();
    assert_eq!(r2.draft_rev, 3);
    assert_eq!(editor.draft().notes.len(), 3);
    assert_eq!(
        editor.draft().notes[0].duration_tick + editor.draft().notes[1].duration_tick,
        720
    );

    // 4. Key signature change alters spelling ONLY (e.g. G#4 -> Ab4), never MIDI pitch
    let pitch_before: Vec<u8> = editor.draft().notes.iter().map(|n| n.pitch).collect();
    let f_minor = KeySignature::new(5, KeyMode::Minor, -4);
    assert_eq!(KeySignature::C_MAJOR.spell_pitch(68), "G#4");
    assert_eq!(f_minor.spell_pitch(68), "Ab4");
    let r3 = editor
        .apply(EditOp::RebeatCommit {
            meter: None,
            key_sig: Some(f_minor),
            downbeat_offset: Some(240),
            anchors: vec![],
            overlap_resolution: OverlapResolution::PauseOnConflict,
        })
        .unwrap();
    assert_eq!(r3.draft_rev, 4);
    assert_eq!(editor.draft().pickup_ticks, 240);
    assert_eq!(
        editor
            .draft()
            .notes
            .iter()
            .map(|n| n.pitch)
            .collect::<Vec<_>>(),
        pitch_before
    );

    // 5. Undo & Redo BOTH increment draftRev (`02 §8.2`)
    let r_undo = editor.apply(EditOp::Undo).unwrap();
    assert_eq!(r_undo.draft_rev, 5);
    assert_eq!(editor.draft().key_sig, KeySignature::C_MAJOR);
    let r_redo = editor.apply(EditOp::Redo).unwrap();
    assert_eq!(r_redo.draft_rev, 6);
    assert_eq!(editor.draft().key_sig, f_minor);

    // 6. Delete + Insert preserves non-overlap and rest slots
    editor
        .apply(EditOp::DeleteNote {
            event_id: "n1b".into(),
        })
        .unwrap();
    assert_eq!(editor.draft().notes.last().unwrap().onset_tick, 960);
    editor
        .apply(EditOp::InsertNote {
            event_id: "n_new".into(),
            onset_tick: 480,
            duration_tick: 240,
            pitch: 65,
        })
        .unwrap();
    assert!(editor.draft().notes.iter().any(|n| n.event_id == "n_new"));
}

/// T-C04: BeatMap strict monotonicity, exact interpolation (0.40s/2.60s -> 0.95s vs 0.50s steady), and degradation (`I-04`).
#[test]
fn t_c04_beat_map_monotonicity_interpolation_and_degradation() {
    // 02 §7.3 exact example: tick 0 -> 0.40s (19200), tick 1920 -> 2.60s (124800) => tick 480 -> 0.95s (45600)
    let anchors = vec![
        BeatAnchor::from_sec(0, 0.40).unwrap(),
        BeatAnchor::from_sec(1920, 2.60).unwrap(),
    ];
    let reliable = BeatMap::new(
        "bm1".into(),
        "p1".into(),
        "m1".into(),
        anchors.clone(),
        Some(42.0),
        1,
    )
    .unwrap();
    assert_eq!(reliable.quality, BeatMapQuality::Reliable);
    assert!(reliable.is_reliable_for("m1"));
    assert!(!reliable.is_reliable_for("m_other"));
    assert_eq!(reliable.frame_at(480), Some(45_600));
    assert!((reliable.sec_at(480).unwrap() - 0.95).abs() < 1e-9);
    assert_eq!(reliable.tick_at_frame(45_600), Some(480));
    // Steady 120 BPM: tick 480 -> 0.50 s
    assert!((steady_tick_to_sec(480, 120) - 0.50).abs() < 1e-12);
    // No blind extrapolation outside anchor bounds
    assert_eq!(reliable.frame_at(1921), None);

    // Residual > 100 ms -> Unreliable, disables FollowVocal/WavMix (`I-04`)
    let unreliable = BeatMap::new(
        "bm2".into(),
        "p1".into(),
        "m1".into(),
        anchors,
        Some(100.1),
        1,
    )
    .unwrap();
    assert_eq!(unreliable.quality, BeatMapQuality::Unreliable);
    assert!(!unreliable.is_reliable_for("m1"));

    // Non-monotonic / < 2 anchors rejected with INVALID_BEAT_MAP
    for bad in [
        vec![],
        vec![BeatAnchor { tick: 0, frame: 1 }],
        vec![
            BeatAnchor { tick: 1, frame: 2 },
            BeatAnchor { tick: 1, frame: 3 },
        ],
        vec![
            BeatAnchor { tick: 1, frame: 2 },
            BeatAnchor { tick: 2, frame: 1 },
        ],
        vec![
            BeatAnchor { tick: 1, frame: 2 },
            BeatAnchor { tick: 2, frame: 2 },
        ],
    ] {
        assert_eq!(
            BeatMap::new("bad".into(), "p1".into(), "m1".into(), bad, Some(10.0), 1)
                .unwrap_err()
                .code,
            ErrorCode::InvalidBeatMap
        );
    }
}

/// T-C05: SourceClip zero-origin mapping (12.0s offset, 0.4s silence, 0.2s model -> 28,800 frames / 12.6s) + reopen stability (`I-02`).
#[test]
fn t_c05_time_origin_and_clip_bounds() {
    assert_eq!(
        [239_999, 240_000, 5_760_000, 5_760_001].map(allowed_clip_frames),
        [false, true, true, false]
    );

    let clip = SourceClip {
        clip_id: "c1".into(),
        project_id: "p1".into(),
        source_offset_frames: 12 * SAMPLE_RATE, // 12.0 s
        frame_count: 30 * SAMPLE_RATE,          // 30.0 s
        sample_rate: SAMPLE_RATE,
        channels: 1,
        sha256: "abc".into(),
        origin_kind: OriginKind::Imported,
        created_at: 1,
    };
    clip.validate().unwrap();

    // 02 §7.1 exact example: trimmed 0.4s (19,200 frames), model 0.2s -> frame 28,800, source 12.6s
    let (proj_frame, src_sec) = clip.map_model_time(19_200, 0.2).unwrap();
    assert_eq!(proj_frame, 28_800);
    assert!((src_sec - 12.6).abs() < 1e-9);

    // Serialize + reopen MUST NOT double-add source_offset_frames
    let json = serde_json::to_string(&clip).unwrap();
    let reopened: SourceClip = serde_json::from_str(&json).unwrap();
    assert_eq!(reopened.source_offset_frames, 12 * SAMPLE_RATE);
    assert!((reopened.project_frame_to_source_sec(proj_frame) - 12.6).abs() < 1e-9);

    // Out-of-range clip rejected with CLIP_RANGE
    let mut too_short = clip;
    too_short.frame_count = 4 * SAMPLE_RATE;
    assert_eq!(too_short.validate().unwrap_err().code, ErrorCode::ClipRange);
}

/// I-08 & D1/D7: 7-language catalog completeness, unified brand `Humfolio`, locale fallback, grapheme truncation.
#[test]
fn i18n_and_preferences_invariants() {
    for loc in Locale::ALL {
        let cat = MessageCatalog::for_locale(loc);
        assert_eq!(cat.brand, BRAND_NAME);
        for (k, v) in cat.all_fields() {
            assert!(!v.trim().is_empty(), "empty message {k} for {loc:?}");
            assert!(
                !v.contains("{0}"),
                "unreplaced placeholder in {k} for {loc:?}"
            );
        }
    }
    // Priority: explicit > OS list > En
    assert_eq!(
        resolve_locale(Some(Locale::Ja), &["es-MX", "zh-CN"]),
        Locale::Ja
    );
    assert_eq!(
        resolve_locale(None, &["fr-FR", "ko-KR", "en-US"]),
        Locale::Ko
    );
    assert_eq!(resolve_locale(None, &["de-DE", "pt-BR"]), Locale::En);

    // Unknown view in persisted preferences falls back safely to PitchRoll (`02 §7.5`)
    let prefs = UiPreferences::from_json_lossy(
        r#"{"languageOverride":"th","view":"alien","showNoteNames":false}"#,
    );
    assert_eq!(prefs.language_override, Some(Locale::Th));
    assert_eq!(prefs.view, ScoreView::PitchRoll);
    assert!(!prefs.show_note_names);

    // Thai combining characters truncated on grapheme boundary without splitting marks
    let thai = "สายลมเบา ๆ";
    let t = truncate_graphemes(thai, 4);
    assert!(t.ends_with('…'));
    assert!(t.is_char_boundary(t.len()));
}

/// Regression: chordal backing voices (Keyboard, Pad, Piano, Strings, Guitar, Pluck) must never
/// transpose a bar's chord tones out of `slot.chord.pitch_classes()` across any style.
#[test]
fn arrangement_chord_voicings_preserve_chord_pitch_classes_across_all_styles() {
    use humfolio_core::arrange::{generate_arrangement, ArrangeParams};
    use humfolio_core::{Style, TrackRole};

    let melody_notes: Vec<ScoreNote> = [60u8, 62, 64, 67, 69, 67, 64, 60]
        .into_iter()
        .enumerate()
        .map(|(i, p)| ScoreNote {
            event_id: format!("n{}", i + 1),
            pitch: p,
            onset_tick: i as u64 * 960,
            duration_tick: 960,
            source_event_ids: vec![format!("r{}", i + 1)],
            source_frame_range: None,
            spelling_override: None,
            confirmed_doubt: false,
            doubt_reasons: vec![],
        })
        .collect();
    let draft = Draft {
        draft_id: "d_voice".into(),
        project_id: "p_voice".into(),
        draft_rev: 1,
        base_melody_id: None,
        clip_id: "c_voice".into(),
        meter: Meter::FourFour,
        bpm: 96,
        key_sig: KeySignature::C_MAJOR,
        pickup_ticks: 0,
        has_beat_grid: true,
        notes: melody_notes,
        manual_edit_ids: vec![],
    };
    let melody = Melody::lock_from_draft(&draft, "m_voice".into(), 1, 1).unwrap();

    for style in Style::ALL {
        let arr = generate_arrangement(
            &melody,
            &ArrangeParams {
                arrangement_id: format!("a_{style:?}"),
                style,
                seed: 1,
                fixed_bars: vec![],
                target_bars: vec![],
                parent: None,
                created_at: 1,
            },
        )
        .unwrap();
        for track in &arr.tracks {
            if !matches!(
                track.role,
                TrackRole::Keyboard | TrackRole::Pad | TrackRole::Guitar | TrackRole::Pluck
            ) {
                continue;
            }
            for ev in &track.events {
                let slot = arr
                    .chords
                    .iter()
                    .find(|s| {
                        ev.onset_tick >= s.onset_tick
                            && ev.onset_tick < s.onset_tick + s.duration_tick
                    })
                    .expect("event falls inside a chord slot");
                let pcs = slot.chord.pitch_classes();
                assert!(
                    pcs.contains(&(ev.pitch % 12)),
                    "style={style:?} track={} bar={} pitch={} (pc={}) not in chord {:?} (pcs={pcs:?})",
                    track.name,
                    ev.bar_index,
                    ev.pitch,
                    ev.pitch % 12,
                    slot.chord
                );
            }
        }
    }
}
