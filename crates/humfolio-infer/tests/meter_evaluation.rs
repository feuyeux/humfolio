//! Deterministic K2b calibration fixtures, independent of audio transcription.
use humfolio_core::quantize::{quantize_raw_notes, QuantizeOptions};
use humfolio_core::{Meter, NoteSource, RawNote, SAMPLE_RATE};
use humfolio_infer::{evaluate_k2b_meter, evaluate_k2b_rhythm};

const JITTER_MS: &[i64] = &[0, 15, -12, 20, -5, -18, 9];

fn pulses(bpm: u16, period: u64, pickup: u64, jitter: &[i64], accent_tenths: u64) -> Vec<RawNote> {
    let beat = SAMPLE_RATE * 60 / u64::from(bpm);
    (0..24)
        .zip(jitter.iter().cycle())
        .map(|(i, jitter_ms)| {
            // Independent of the 120 BPM core examples. Start after silence
            // and perturb each onset by up to 20 ms.
            let start_frame = (SAMPLE_RATE / 3 + i * beat).saturating_add_signed(jitter_ms * 48);
            let duration = if i % period == pickup {
                accent_tenths
            } else {
                4
            };
            RawNote {
                event_id: format!("p{i}"),
                start_frame,
                end_frame: start_frame + beat * duration / 10,
                midi_pitch: 60,
                continuous_pitch: 60.0,
                pitch_curve_ref: None,
                source: NoteSource::Model,
                doubt_reasons: vec![],
            }
        })
        .collect()
}

fn check_downbeats(
    bpms: &[u16],
    fixture: impl Fn(u16, u64, u64) -> (Vec<RawNote>, u64),
) -> humfolio_core::Result<()> {
    let opts = QuantizeOptions {
        allow_sixteenth_grid: true,
        ..Default::default()
    };
    for &bpm in bpms {
        for meter in [Meter::ThreeFour, Meter::FourFour] {
            let period = u64::from(meter.beats_per_bar());
            for pickup in 0..period {
                let (raw, first) = fixture(bpm, period, pickup);
                let q = quantize_raw_notes("p", "d", "c", &raw, &opts)?;
                assert!(
                    evaluate_k2b_meter(meter, first, &q.draft),
                    "expected {bpm} BPM {meter:?} downbeat at frame {first}, got {} BPM {:?} pickup {} ticks",
                    q.draft.bpm, q.draft.meter, q.draft.pickup_ticks
                );
            }
        }
    }
    Ok(())
}

#[test]
fn meter_and_first_downbeat_with_timing_variation() -> humfolio_core::Result<()> {
    check_downbeats(&[80, 96, 128, 144], |bpm, period, pickup| {
        let raw = pulses(bpm, period, pickup, JITTER_MS, 9);
        let first = SAMPLE_RATE / 3 + pickup * SAMPLE_RATE * 60 / u64::from(bpm);
        (raw, first)
    })
}

#[test]
fn extra_eighth_pickup_with_different_tempos_and_timing_variation() -> humfolio_core::Result<()> {
    let jitter = [0, -9, 17, -4, 12, -8, 2, -13, 10];
    check_downbeats(&[72, 90, 104, 112, 132, 150], |bpm, period, pickup| {
        let beat = SAMPLE_RATE * 60 / u64::from(bpm);
        let mut raw = pulses(bpm, period, pickup, &jitter, 8);
        raw.truncate(20);
        let mut intro = raw[0].clone();
        intro.event_id = "intro".into();
        intro.end_frame = intro.start_frame + beat / 3;
        for note in &mut raw {
            note.start_frame += beat / 2;
            note.end_frame += beat / 2;
        }
        raw.insert(0, intro);
        let first = SAMPLE_RATE / 3 + pickup * beat + beat / 2;
        (raw, first)
    })
}

#[test]
fn rhythm_f1_alone_cannot_detect_the_wrong_time_signature() {
    let raw = pulses(96, 3, 1, JITTER_MS, 9);
    let first = raw[0].start_frame + 30_000;
    let draft = |meter| {
        let opts = QuantizeOptions {
            override_bpm: Some(96),
            override_meter: Some(meter),
            first_downbeat_frame: Some(first),
            ..Default::default()
        };
        quantize_raw_notes("p", "d", "c", &raw, &opts)
            .unwrap()
            .draft
    };
    let reference = draft(Meter::ThreeFour);
    let wrong = draft(Meter::FourFour);
    assert_eq!(evaluate_k2b_rhythm(&reference.notes, &wrong.notes).f1, 1.0);
    assert!(!evaluate_k2b_meter(Meter::ThreeFour, first, &wrong));
    let limit = first + SAMPLE_RATE / 10;
    assert!(evaluate_k2b_meter(Meter::ThreeFour, limit, &reference));
    assert!(!evaluate_k2b_meter(Meter::ThreeFour, limit + 1, &reference));
}
