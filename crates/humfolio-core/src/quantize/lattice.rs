//! A bounded Viterbi lattice. An edge chooses both the previous release and
//! the next attack. Releases do not influence later costs, so they can be
//! minimized analytically instead of enumerating every possible rest.
use crate::{RawNote, POLICY};

#[derive(Clone, Copy)]
struct State {
    slot: u64,
    cost: f64,
    previous: usize,
    release: u64,
}

fn release_cost(start: u64, next: u64, ideal: f64) -> (u64, f64) {
    let end = (ideal.round() as u64).clamp(start + 1, next);
    (end, 0.35 * (end as f64 - ideal).powi(2))
}

pub(super) fn solve(raw: &[RawNote], frames_per_grid: f64, grid_ticks: u64) -> Vec<(u64, u64)> {
    if raw.len() <= 1 || grid_ticks >= 240 {
        return solve_with_phase(raw, frames_per_grid, grid_ticks, 0.0).0;
    }
    // Search small global phase adjustments (within +/- 0.75 grid units, keeping raw[0] at slot 0)
    // so slight timing offset on the very first syllable does not push an entire eighth-note phrase
    // onto odd sixteenth-note (.25 / .75) offbeats.
    let mut best_path = Vec::new();
    let mut best_cost = f64::INFINITY;
    for step in -3i32..=3 {
        let phase = f64::from(step) * 0.25;
        let (path, cost) = solve_with_phase(raw, frames_per_grid, grid_ticks, phase);
        // Tiny preference for zero phase shift when costs tie (keeps exact synthetic alignments)
        let total = cost + 0.04 * phase * phase;
        if total < best_cost {
            best_cost = total;
            best_path = path;
        }
    }
    best_path
}

fn solve_with_phase(
    raw: &[RawNote],
    frames_per_grid: f64,
    grid_ticks: u64,
    phase_shift: f64,
) -> (Vec<(u64, u64)>, f64) {
    let origin = raw[0].start_frame;
    let slot = |frame: u64| ((frame - origin) as f64 / frames_per_grid + phase_shift).max(0.0);
    let mut layers = vec![vec![State {
        slot: 0,
        cost: 0.0,
        previous: 0,
        release: 0,
    }]];
    for (i, pair) in raw.windows(2).enumerate() {
        let start = slot(pair[1].start_frame);
        let base = start.round() as u64;
        let previous = &layers[i];
        // Always include a reachable slot for very dense consecutive attacks.
        let earliest = previous[0].slot + 1;
        let prev_gap = (pair[1].start_frame - pair[0].start_frame) as f64 / frames_per_grid;
        let next_gap = raw.get(i + 2).map_or(2.0, |n| {
            (n.start_frame - pair[1].start_frame) as f64 / frames_per_grid
        });
        let slow_context = prev_gap >= 1.65 && next_gap >= 1.65;
        let mut next = Vec::with_capacity(5);
        for candidate in base.saturating_sub(2).max(earliest)..=(base + 2).max(earliest) {
            let mut best = State {
                slot: candidate,
                cost: f64::INFINITY,
                previous: 0,
                release: 0,
            };
            let sync = if (candidate * grid_ticks).is_multiple_of(240) {
                0.0
            } else if slow_context {
                POLICY.quantize_sync_cost * 3.0
            } else {
                POLICY.quantize_sync_cost
            };
            let onset_cost = (candidate as f64 - start).powi(2) + sync;
            for (index, prev) in previous
                .iter()
                .enumerate()
                .take_while(|(_, p)| p.slot < candidate)
            {
                let (release, offset_cost) =
                    release_cost(prev.slot, candidate, slot(pair[0].end_frame));
                // Penalize abrupt expansion/compression of adjacent intervals.
                let expected = start - slot(pair[0].start_frame);
                let delta = (candidate - prev.slot) as f64 - expected;
                let warp = 0.16 * delta.powi(2) / expected.max(1.0);
                let cost = prev.cost + onset_cost + offset_cost + warp;
                if cost < best.cost {
                    best = State {
                        slot: candidate,
                        cost,
                        previous: index,
                        release,
                    };
                }
            }
            next.push(best);
        }
        layers.push(next);
    }
    let mut best_cost = f64::INFINITY;
    let mut state = 0;
    let mut end = 0;
    for (index, last) in layers[raw.len() - 1].iter().enumerate() {
        let (release, cost) = release_cost(last.slot, u64::MAX, slot(raw[raw.len() - 1].end_frame));
        if last.cost + cost < best_cost {
            best_cost = last.cost + cost;
            state = index;
            end = release;
        }
    }
    let mut path = Vec::with_capacity(raw.len());
    for layer in layers.iter().rev() {
        let s = layer[state];
        path.push((s.slot, end));
        end = s.release;
        state = s.previous;
    }
    path.reverse();
    (path, best_cost)
}

/// Fit a smoothly accelerating/decelerating pulse only when all intervals
/// agree with the trend. Syncopation, intentional rests or changes of note
/// length invalidate this candidate. Original frame evidence remains intact.
pub(super) fn drift_corrected(raw: &[RawNote], frames_per_grid: f64) -> Option<Vec<RawNote>> {
    if raw.len() < 7 {
        return None;
    }
    let gaps: Vec<_> = raw
        .windows(2)
        .map(|w| (w[1].start_frame - w[0].start_frame) as f64)
        .collect();
    let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
    let center = (gaps.len() - 1) as f64 * 0.5;
    let mut covariance = 0.0;
    let mut variance = 0.0;
    for (i, &gap) in gaps.iter().enumerate() {
        let x = i as f64 - center;
        covariance += x * (gap - mean);
        variance += x * x;
    }
    let slope = covariance / variance;
    if !(0.06..=0.55).contains(&(slope.abs() * center * 2.0 / mean)) {
        return None;
    }
    let period = |i: usize| mean + slope * (i as f64 - center);
    if gaps
        .iter()
        .enumerate()
        .any(|(i, g)| (g - period(i)).abs() > mean * 0.075)
    {
        return None;
    }
    let pulse = mean / frames_per_grid;
    let step = pulse.round();
    if step < 1.0 || (pulse - step).abs() > 0.25 {
        return None;
    }
    let target = step * frames_per_grid;
    let mut projected = raw.to_vec();
    for (i, note) in projected.iter_mut().enumerate() {
        let length = (note.end_frame - note.start_frame) as f64 / period(i);
        note.start_frame = (target * i as f64).round() as u64;
        note.end_frame = note.start_frame + (length * target).round() as u64;
    }
    Some(projected)
}
