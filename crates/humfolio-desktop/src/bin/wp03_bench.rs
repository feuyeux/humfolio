#![forbid(unsafe_code)]

//! WP-03 visible-window SVG & state-update benchmark harness for 30 s and 120 s projects (`02 §2.1`).

#![expect(
    clippy::cast_possible_truncation,
    reason = "Benchmark note counts and timer samples are bounded by the 30 s / 120 s fixture sizes."
)]

use std::time::Instant;

use humfolio_core::{KeySignature, Meter, ScoreNote};
use humfolio_score::render_pitch_roll_svg;

fn make_notes(seconds: u64) -> Vec<ScoreNote> {
    // 2 notes per second (120 BPM 8th/quarter mix) -> 60 notes for 30 s, 240 notes for 120 s
    let count = (seconds * 2) as usize;
    (0..count)
        .map(|i| ScoreNote {
            event_id: format!("n{i}"),
            pitch: 60 + ((i % 12) as u8),
            onset_tick: (i as u64) * 240,
            duration_tick: 240,
            source_event_ids: vec![],
            source_frame_range: None,
            spelling_override: None,
            confirmed_doubt: false,
            doubt_reasons: vec![],
        })
        .collect()
}

fn bench_scenario(label: &str, secs: u64) {
    let notes = make_notes(secs);
    let mut times_us = Vec::with_capacity(30);
    // Warmup
    let _ = render_pitch_roll_svg(
        &notes,
        Meter::FourFour,
        0,
        KeySignature::C_MAJOR,
        true,
        Some("n5"),
        (0, 7680),
        960,
        240,
    );
    // 30 scroll/drag iterations (`02 §2.1`)
    for i in 0..30u64 {
        let start = i * 480;
        let t0 = Instant::now();
        let svg = render_pitch_roll_svg(
            &notes,
            Meter::FourFour,
            0,
            KeySignature::C_MAJOR,
            true,
            Some("n5"),
            (start, start + 7680),
            960,
            240,
        );
        let dt = t0.elapsed().as_secs_f64() * 1_000.0;
        assert!(!svg.is_empty());
        times_us.push(dt);
    }
    times_us.sort_by(f64::total_cmp);
    let p95 = times_us[28]; // 29th of 30
    println!(
        "{label} ({secs}s, {} notes): median={:.3} ms, p95={:.3} ms (budget <= 16.7 ms)",
        notes.len(),
        times_us[15],
        p95
    );
    assert!(p95 <= 16.7, "visible-window render budget exceeded");
}

fn main() {
    bench_scenario("Visible-window PitchRoll SVG", 30);
    bench_scenario("Visible-window PitchRoll SVG", 120);
}
