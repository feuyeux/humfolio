use humfolio_core::{Arrangement, Melody, TrackRole};
use humfolio_infer::EvalNote;
use serde_json::{json, Value};

pub fn ratio(a: usize, b: usize) -> Option<f64> {
    (b != 0).then(|| rounded(a as f64 / b as f64))
}

pub fn rounded(x: f64) -> f64 {
    (x * 1e5).round() / 1e5
}

// Monotone onset alignment. Missing/extra onsets are split/merge proxies,
// never ground truth about the edits a human will choose.
pub fn edits(reference: &[EvalNote], estimated: &[EvalNote], seconds: u32) -> Value {
    let (mut missing, mut extra, mut shifted, mut timed, mut octaves) = (0, 0, 0, 0, 0);
    let mut estimates = estimated.iter().peekable();
    for r in reference {
        while estimates
            .next_if(|e| e.onset_sec < r.onset_sec - 0.10)
            .is_some()
        {
            extra += 1;
        }
        if let Some(e) = estimates.next_if(|e| e.onset_sec <= r.onset_sec + 0.10) {
            let distance = (r.midi_pitch - e.midi_pitch).abs();
            shifted += usize::from(distance > 0.50);
            octaves += usize::from((distance - 12.).abs() <= 0.5);
            timed += usize::from(
                (r.offset_sec - e.offset_sec).abs()
                    > 0.05f64.max((r.offset_sec - r.onset_sec) * 0.2),
            );
        } else {
            missing += 1;
        }
    }
    extra += estimates.count();
    json!({"split":missing,"merge":extra,"pitch":shifted,"duration":timed,
    "per_min":rounded((missing+extra+shifted+timed) as f64*60./f64::from(seconds)),
    "octave_rate":ratio(octaves,reference.len())})
}

pub fn harmony(m: &Melody, arr: &Arrangement) -> Value {
    let (mut clash, mut strong, mut masks, mut events, mut motion, mut moves) = (0, 0, 0, 0, 0, 0);
    for s in &arr.chords {
        let pcs = s.chord.pitch_classes();
        for n in m.notes().iter().filter(|n| {
            n.onset_tick >= s.onset_tick
                && n.onset_tick < s.onset_tick + s.duration_tick
                && (n.onset_tick - m.pickup_ticks()).is_multiple_of(960)
        }) {
            clash += usize::from(!pcs.contains(&(n.pitch % 12)));
            strong += 1;
        }
    }
    for track in arr.tracks.iter().filter(|t| t.role != TrackRole::Drums) {
        let mut prev: Option<u8> = None;
        for group in track.events.chunk_by(|a, b| a.bar_index == b.bar_index) {
            let Some(first) = group.first() else { continue };
            if let Some(p) = prev {
                moves += 1;
                motion += usize::from(p.abs_diff(first.pitch));
            }
            prev = group.last().map(|e| e.pitch);
            for e in group {
                events += 1;
                let i = m
                    .notes()
                    .partition_point(|n| n.onset_tick + n.duration_tick <= e.onset_tick);
                masks += usize::from(
                    m.notes()[i..]
                        .iter()
                        .take_while(|n| n.onset_tick < e.onset_tick + e.duration_tick)
                        .any(|n| n.pitch.abs_diff(e.pitch) <= 2),
                );
            }
        }
    }
    json!({"strong_conflict_rate":ratio(clash,strong),"mask_rate":ratio(masks,events),"bar_motion_semitones":ratio(motion,moves)})
}

#[test]
fn extra_and_missing_onsets_do_not_shift_the_tail() {
    let n = |s| EvalNote {
        onset_sec: s,
        offset_sec: s + 0.3,
        midi_pitch: 60.,
    };
    let metrics = edits(&[n(0.), n(1.), n(2.)], &[n(0.), n(0.5), n(2.)], 6);
    assert_eq!(metrics["per_min"], 20.);
    assert_eq!(metrics["merge"], 1);
    assert_eq!(metrics["split"], 1);
}
