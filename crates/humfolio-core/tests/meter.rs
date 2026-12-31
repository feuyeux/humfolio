//! Synthetic timing regressions. These do not measure accuracy on recorded voices.
use humfolio_core::quantize::{quantize_raw_notes, QuantizeOptions};
use humfolio_core::{
    DraftEditor, EditOp, Meter, NoteSource, OverlapResolution, RawNote, TICKS_PER_QUARTER,
};

fn pulse_train(period: u64, pickup: u64, downbeat_ms: u64, other_ms: u64) -> Vec<RawNote> {
    (0..24)
        .map(|i| {
            let start_frame = (250 + i * 500) * 48;
            let duration = if i % period == pickup {
                downbeat_ms
            } else {
                other_ms
            };
            RawNote {
                event_id: format!("pulse-{i}"),
                start_frame,
                end_frame: start_frame + duration * 48,
                midi_pitch: 60,
                continuous_pitch: 60.0,
                pitch_curve_ref: None,
                source: NoteSource::Model,
                doubt_reasons: Vec::new(),
            }
        })
        .collect()
}

#[test]
fn regular_pulses_do_not_favor_the_meter_with_more_bar_lines() {
    for meter in [Meter::ThreeFour, Meter::FourFour] {
        let raw = pulse_train(u64::from(meter.beats_per_bar()), 0, 475, 225);
        let q = quantize_raw_notes("p", "d", "c", &raw, &QuantizeOptions::default()).unwrap();
        assert_eq!(q.estimated_bpm, 120);
        assert_eq!((q.draft.meter, q.draft.pickup_ticks), (meter, 0));
        for (note, beat) in q.draft.notes.iter().zip(0u64..) {
            assert_eq!(note.onset_tick, beat * TICKS_PER_QUARTER);
        }
    }
}

#[test]
fn find_the_bar_offset_across_the_phrase_instead_of_only_the_first_two_notes() {
    for meter in [Meter::FourFour, Meter::ThreeFour] {
        let period = u64::from(meter.beats_per_bar());
        for pickup in 1..period {
            let raw = pulse_train(period, pickup, 475, 225);
            let q = quantize_raw_notes("p", "d", "c", &raw, &QuantizeOptions::default()).unwrap();
            assert_eq!(
                (q.estimated_meter, q.draft.pickup_ticks),
                (meter, pickup * TICKS_PER_QUARTER)
            );
            assert_eq!(q.draft.notes[0].onset_tick, 0);
            assert_eq!(q.beat_anchors[0].frame, raw[0].start_frame);
        }
    }
}

#[test]
fn a_repeated_short_accent_can_also_mark_beat_one() {
    for (period, meter) in [(4, Meter::FourFour), (3, Meter::ThreeFour)] {
        for pickup in 0..period {
            let raw = pulse_train(period, pickup, 225, 475);
            let q = quantize_raw_notes("p", "d", "c", &raw, &QuantizeOptions::default()).unwrap();
            assert_eq!(
                (q.draft.meter, q.draft.pickup_ticks),
                (meter, pickup * TICKS_PER_QUARTER)
            );
        }
    }
}

#[test]
fn one_long_release_is_not_a_recurring_accent() {
    let mut raw = pulse_train(4, 0, 225, 225);
    for extra_frames in [0, 48_000] {
        raw.last_mut().unwrap().end_frame += extra_frames;
        let q = quantize_raw_notes("p", "d", "c", &raw, &QuantizeOptions::default()).unwrap();
        assert_eq!((q.draft.meter, q.draft.pickup_ticks), (Meter::FourFour, 0));
    }
}

#[test]
fn short_phrase_keeps_its_eighth_pickup_unless_beat_one_is_explicit() {
    let mut raw = pulse_train(4, 0, 225, 475);
    raw.truncate(3);
    raw[0].start_frame += 12_000;
    raw[0].end_frame += 12_000;
    let mut opts = QuantizeOptions {
        override_bpm: Some(120),
        override_meter: Some(Meter::ThreeFour),
        allow_sixteenth_grid: true,
        ..Default::default()
    };
    let draft =
        |opts: &QuantizeOptions| quantize_raw_notes("p", "d", "c", &raw, opts).unwrap().draft;
    assert_eq!(draft(&opts).pickup_ticks, 240);
    opts.first_downbeat_frame = Some(raw[0].start_frame);
    assert_eq!(draft(&opts).pickup_ticks, 0);
    opts.first_downbeat_frame = Some(raw[0].start_frame + 18_000);
    let explicit = draft(&opts);
    assert_eq!(
        (explicit.meter, explicit.pickup_ticks),
        (Meter::ThreeFour, 360)
    );
}

#[test]
fn switching_to_three_four_keeps_the_bar_line_and_an_undoable_partial_bar() {
    let mut raw = pulse_train(4, 3, 475, 225);
    let mut intro = raw[0].clone();
    intro.event_id = "intro".into();
    intro.start_frame = 0;
    intro.end_frame = 10_000;
    raw.insert(0, intro);
    let q = quantize_raw_notes("p", "d", "c", &raw, &QuantizeOptions::default()).unwrap();
    assert_eq!(
        (q.draft.meter, q.draft.pickup_ticks),
        (Meter::FourFour, 1680)
    );
    let mut editor = DraftEditor::new(q.draft.clone());
    editor
        .apply(EditOp::RebeatCommit {
            meter: Some(Meter::ThreeFour),
            key_sig: None,
            downbeat_offset: None,
            anchors: Vec::new(),
            overlap_resolution: OverlapResolution::PauseOnConflict,
        })
        .unwrap();
    assert_eq!(editor.draft().pickup_ticks, 240);
    assert_eq!(editor.draft().notes, q.draft.notes);
    editor.apply(EditOp::Undo).unwrap();
    assert_eq!(editor.draft().pickup_ticks, 1680);
}
