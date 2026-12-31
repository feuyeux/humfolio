#![forbid(unsafe_code)]

//! `mir_eval`-compatible transcription & rhythm evaluation metrics (`02 §10.2 / K2a / K2b`).

use humfolio_core::{steady_tick_to_frame, Draft, Meter, ScoreNote, SAMPLE_RATE};
use serde::{Deserialize, Serialize};

/// Reference or predicted acoustic note in seconds + continuous MIDI pitch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EvalNote {
    pub onset_sec: f64,
    pub offset_sec: f64,
    pub midi_pitch: f64,
}

/// Precision / Recall / F1 summary.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrfMetrics {
    pub matched: usize,
    pub ref_count: usize,
    pub est_count: usize,
    pub precision: f64,
    pub recall: f64,
    pub f1: f64,
}

impl PrfMetrics {
    pub fn from_counts(matched: usize, ref_count: usize, est_count: usize) -> Self {
        let precision = if est_count == 0 {
            0.0
        } else {
            matched as f64 / est_count as f64
        };
        let recall = if ref_count == 0 {
            0.0
        } else {
            matched as f64 / ref_count as f64
        };
        let f1 = if ref_count + est_count == 0 {
            0.0
        } else {
            2.0 * matched as f64 / (ref_count + est_count) as f64
        };
        Self {
            matched,
            ref_count,
            est_count,
            precision,
            recall,
            f1,
        }
    }
}

/// Evaluate `K2a` (`mir_eval.transcription` 1-to-1 maximum bipartite matching):
/// - `onset_tol_sec = 0.050` (50 ms)
/// - `pitch_tol_semitones = 0.50` (50 cents)
/// - If `check_offset`: `|offset_ref - offset_est| <= max(0.050, 0.20 * ref_dur)`
pub fn evaluate_k2a(
    reference: &[EvalNote],
    estimated: &[EvalNote],
    check_offset: bool,
) -> PrfMetrics {
    if reference.is_empty() || estimated.is_empty() {
        return PrfMetrics::from_counts(0, reference.len(), estimated.len());
    }
    let mut adj = vec![Vec::new(); reference.len()];
    for (i, r) in reference.iter().enumerate() {
        let ref_dur = (r.offset_sec - r.onset_sec).max(0.0);
        let offset_tol = 0.050f64.max(0.20 * ref_dur);
        for (j, e) in estimated.iter().enumerate() {
            let onset_ok = (r.onset_sec - e.onset_sec).abs() <= 0.050;
            let pitch_ok = (r.midi_pitch - e.midi_pitch).abs() <= 0.50;
            let offset_ok = !check_offset || (r.offset_sec - e.offset_sec).abs() <= offset_tol;
            if onset_ok && pitch_ok && offset_ok {
                adj[i].push(j);
            }
        }
    }
    let matched = max_bipartite_matching(&adj, estimated.len());
    PrfMetrics::from_counts(matched, reference.len(), estimated.len())
}

/// K2b for one steady-tempo initial draft, before aligning the scores for F1.
/// The annotated first downbeat is relative to the clip, including leading silence.
pub fn evaluate_k2b_meter(meter: Meter, downbeat_frame: u64, draft: &Draft) -> bool {
    if !draft.has_beat_grid || draft.meter != meter || draft.pickup_ticks >= meter.bar_ticks() {
        return false;
    }
    let Some((origin, _)) = draft
        .notes
        .first()
        .filter(|n| n.onset_tick == 0)
        .and_then(|n| n.source_frame_range)
    else {
        return false;
    };
    steady_tick_to_frame(draft.pickup_ticks, draft.bpm)
        .and_then(|offset| origin.checked_add(offset))
        .is_some_and(|frame| frame.abs_diff(downbeat_frame) <= SAMPLE_RATE / 10)
}

/// Evaluate `K2b` rhythmic F1: 1-to-1 exact match on `(onsetTick, durationTick)` after downbeat alignment.
pub fn evaluate_k2b_rhythm(reference: &[ScoreNote], estimated: &[ScoreNote]) -> PrfMetrics {
    if reference.is_empty() || estimated.is_empty() {
        return PrfMetrics::from_counts(0, reference.len(), estimated.len());
    }
    let mut adj = vec![Vec::new(); reference.len()];
    for (i, r) in reference.iter().enumerate() {
        for (j, e) in estimated.iter().enumerate() {
            if r.onset_tick == e.onset_tick && r.duration_tick == e.duration_tick {
                adj[i].push(j);
            }
        }
    }
    let matched = max_bipartite_matching(&adj, estimated.len());
    PrfMetrics::from_counts(matched, reference.len(), estimated.len())
}

/// Verify executor numerical parity against official reference script (`02 §4`: F1 drop <= 0.005).
pub fn verify_executor_parity(ref_f1: f64, cand_f1: f64) -> bool {
    ref_f1.is_finite() && cand_f1.is_finite() && (ref_f1 - cand_f1) <= 0.005
}

/// Kuhn's maximum cardinality bipartite matching (deterministic).
fn max_bipartite_matching(adj: &[Vec<usize>], right_n: usize) -> usize {
    let mut match_r: Vec<Option<usize>> = vec![None; right_n];
    let mut total = 0usize;
    for u in 0..adj.len() {
        let mut seen = vec![false; right_n];
        if dfs_match(u, adj, &mut seen, &mut match_r) {
            total += 1;
        }
    }
    total
}

fn dfs_match(
    u: usize,
    adj: &[Vec<usize>],
    seen: &mut [bool],
    match_r: &mut [Option<usize>],
) -> bool {
    for &v in &adj[u] {
        if seen[v] {
            continue;
        }
        seen[v] = true;
        let can_match = match match_r[v] {
            Some(previous) => dfs_match(previous, adj, seen, match_r),
            None => true,
        };
        if can_match {
            match_r[v] = Some(u);
            return true;
        }
    }
    false
}
