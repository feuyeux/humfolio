use crate::{BeatAnchor, ScoreNote, POLICY, SAMPLE_RATE, TICKS_PER_QUARTER};

/// Independent of note lengths: corroborate recurring phrase starts after
/// breaths, especially on pulse trains with equal quantized durations.
pub(super) fn boundary_contrast(notes: &[ScoreNote], bar: u64, phase: u64) -> f64 {
    let mut strongest = 0.0;
    let mut others = 0.0;
    let mut hits = 0;
    for pair in notes.windows(2) {
        let tick = pair[1].onset_tick;
        if tick % TICKS_PER_QUARTER != phase % TICKS_PER_QUARTER {
            continue;
        }
        let Some(((_, end), (start, _))) =
            pair[0].source_frame_range.zip(pair[1].source_frame_range)
        else {
            continue;
        };
        let breath = start.saturating_sub(end) as f64 / SAMPLE_RATE as f64;
        let rest = ((breath - 0.30) / 0.30).clamp(0.0, 1.0);
        let leap = f64::from(pair[0].pitch.abs_diff(pair[1].pitch).min(7)) / 7.0;
        let weight = 0.24 * rest + 0.16 * leap;
        if tick % bar == phase {
            strongest += weight;
            hits += 1;
        } else {
            others += weight;
        }
    }
    if hits < 3 {
        return 0.0;
    }
    let peers = (bar / TICKS_PER_QUARTER - 1) * hits;
    (strongest / hits as f64 - others / peers as f64).max(0.0)
}

/// Piecewise linear fit using only the training partition. Preserve both
/// banks of long rests. Within each phrase split at the worst residual until
/// every training onset is within the policy tolerance. The verification
/// onsets are never inspected when choosing breakpoints.
pub(super) fn change_points(training: &[BeatAnchor]) -> Vec<BeatAnchor> {
    if training.len() <= 3 || !super::valid_anchors(training) {
        return training.to_vec();
    }
    let mut keep = vec![false; training.len()];
    keep[0] = true;
    let end = training.len() - 1;
    keep[end] = true;
    let mut spans = Vec::new();
    let mut first = 0;
    for (i, pair) in training.windows(2).enumerate() {
        if pair[1].frame - pair[0].frame >= SAMPLE_RATE * 3 {
            keep[i] = true;
            keep[i + 1] = true;
            spans.push((first, i));
            first = i + 1;
        }
    }
    spans.push((first, end));
    while let Some((left, right)) = spans.pop() {
        if right <= left + 1 {
            continue;
        }
        let a = training[left];
        let b = training[right];
        let mut worst = POLICY.anchor_change_ms * (SAMPLE_RATE / 1000);
        let mut split = None;
        for (idx, p) in training.iter().enumerate().take(right).skip(left + 1) {
            let fraction = (p.tick - a.tick) as f64 / (b.tick - a.tick) as f64;
            let predicted = a.frame + (fraction * (b.frame - a.frame) as f64).round() as u64;
            let residual = p.frame.abs_diff(predicted);
            if residual > worst {
                worst = residual;
                split = Some(idx);
            }
        }
        if let Some(mid) = split {
            keep[mid] = true;
            spans.push((left, mid));
            spans.push((mid, right));
        }
    }
    training
        .iter()
        .zip(keep)
        .filter_map(|(&p, retain)| retain.then_some(p))
        .collect()
}
