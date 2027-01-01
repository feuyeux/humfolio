//! Synthetic regressions, not evidence about recorded voices.
use humfolio_core::{
    edit::ConflictChoice,
    quantize::{fit_vocal_anchors, quantize_raw_notes, QuantizeOptions},
    BeatAnchor, Draft, DraftEditor, EditOp, ErrorCode, Meter, NoteSource, OverlapResolution,
    RawNote,
};
use std::collections::BTreeMap;

fn note(id: usize, start: u64, end: u64) -> RawNote {
    RawNote {
        event_id: format!("n{id}"),
        start_frame: start,
        end_frame: end,
        midi_pitch: 61,
        continuous_pitch: 61.0,
        pitch_curve_ref: None,
        source: NoteSource::Model,
        doubt_reasons: Vec::new(),
    }
}

fn draft(notes: &[RawNote]) -> humfolio_core::Result<Draft> {
    quantize_raw_notes(
        "project",
        "draft",
        "clip",
        notes,
        &QuantizeOptions {
            allow_sixteenth_grid: true,
            override_bpm: Some(120),
            ..Default::default()
        },
    )
    .map(|out| out.draft)
}

#[test]
fn later_attack_can_move_earlier_choice_without_erasing_a_unison() {
    let d = draft(&[
        note(0, 0, 4800),
        note(1, 9600, 12000),
        note(2, 12300, 18000),
    ])
    .unwrap();
    assert_eq!(
        d.notes.iter().map(|n| n.onset_tick).collect::<Vec<_>>(),
        [0, 120, 240]
    );
    assert!(d
        .notes
        .iter()
        .all(|n| n.pitch == 61 && n.duration_tick == 120));
}

#[test]
fn ritardando_keeps_pulses_and_independent_onset_evidence() {
    let mut now = 7200;
    let notes: Vec<_> = (0..11)
        .map(|i| {
            let onset = now;
            now += 24000 + 410 * i;
            note(usize::try_from(i).unwrap(), onset, now - 1440)
        })
        .collect();
    let opts = QuantizeOptions {
        allow_sixteenth_grid: true,
        ..Default::default()
    };
    let q = quantize_raw_notes("p", "d", "c", &notes, &opts).unwrap();
    for (i, n) in q.draft.notes.iter().enumerate() {
        assert_eq!(n.onset_tick, i as u64 * 480);
        assert_eq!(
            n.source_frame_range,
            Some((notes[i].start_frame, notes[i].end_frame))
        );
    }
    assert!(q.residual_p95_ms.is_some_and(|e| e < 25.0));
    let mut perturbed = q.draft.notes;
    perturbed[1].source_frame_range.as_mut().unwrap().0 += 9000;
    let (same, residual) = fit_vocal_anchors(&perturbed, q.estimated_meter, 0, q.estimated_bpm);
    assert_eq!(same, q.beat_anchors);
    assert!(residual.unwrap() > 100.);
}

#[test]
fn descending_tap_sequence_is_an_error() {
    let opts = QuantizeOptions {
        tap_frames: vec![0, 4000, 3999, 9000],
        ..Default::default()
    };
    let error = quantize_raw_notes("p", "d", "c", &[note(0, 0, 30000)], &opts).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidBeatMap);
}

fn op(resolution: OverlapResolution) -> EditOp {
    EditOp::RebeatCommit {
        meter: Some(Meter::ThreeFour),
        key_sig: None,
        downbeat_offset: Some(240),
        anchors: vec![
            BeatAnchor { tick: 0, frame: 0 },
            BeatAnchor {
                tick: 1920,
                frame: 96000,
            },
        ],
        overlap_resolution: resolution,
    }
}

#[test]
fn overlap_choices_are_local_and_commit_once() {
    let mut d = draft(&[
        note(0, 0, 24000),
        note(1, 24000, 48000),
        note(2, 48000, 72000),
        note(3, 72000, 96000),
    ])
    .unwrap();
    d.notes[0].source_frame_range = Some((0, 30000));
    d.notes[2].source_frame_range = Some((48000, 78000));
    d.notes[1].onset_tick += 120;
    d.notes[1].duration_tick -= 120;
    d.notes[3].duration_tick -= 120;
    let mut editor = DraftEditor::new(d.clone());
    let err = editor
        .apply(op(OverlapResolution::PauseOnConflict))
        .unwrap_err();
    assert_eq!(err.related_event_ids, ["n0", "n1"]);
    assert_eq!(editor.draft(), &d);
    assert_eq!(editor.undo_len(), 0);
    let choices = BTreeMap::from([("n0".to_owned(), ConflictChoice::Shorten)]);
    let err = editor
        .apply(op(OverlapResolution::PerConflict(choices.clone())))
        .unwrap_err();
    assert_eq!(err.related_event_ids, ["n2", "n3"]);
    let mut chosen = choices;
    chosen.insert("n2".to_owned(), ConflictChoice::Skip);
    editor
        .apply(op(OverlapResolution::PerConflict(chosen)))
        .unwrap();
    assert_eq!(editor.draft().notes[1].onset_tick, 480);
    assert_eq!(editor.draft().notes[0].duration_tick, 480);
    assert_eq!(editor.draft().notes[2..], d.notes[2..]);
    assert_eq!(editor.draft().pickup_ticks, 240);
    assert_eq!(editor.undo_len(), 1);
    editor.apply(EditOp::Undo).unwrap();
    assert_eq!(editor.draft().notes, d.notes);
    assert_eq!(editor.draft().meter, d.meter);
}

#[test]
fn manual_endpoints_and_uncovered_material_are_hard_constraints() {
    let mut d = draft(&[
        note(0, 0, 24000),
        note(1, 24000, 48000),
        note(2, 96000, 120000),
    ])
    .unwrap();
    d.notes[0].duration_tick -= 120;
    d.notes[1].duration_tick -= 120;
    d.notes[2].duration_tick -= 120;
    d.manual_edit_ids.push("n0".into());
    let mut editor = DraftEditor::new(d.clone());
    editor
        .apply(op(OverlapResolution::PauseOnConflict))
        .unwrap();
    let notes = &editor.draft().notes;
    assert_eq!(notes[0], d.notes[0]);
    assert_eq!(notes[1].duration_tick, 480);
    assert_eq!(notes[2], d.notes[2]);
}
