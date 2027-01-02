#![forbid(unsafe_code)]

//! Plateau-aware note segmentation, onset-scoop rejection, stability-weighted pitch estimation,
//! global concert-pitch calibration, and repeated-note unison consistency (`humfolio-infer`).

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "Segment frame indices and weighted median statistics operate on bounded 10 ms hop counts."
)]

use std::ops::Range;

use super::TranscriptionSensitivity;

pub(super) struct Segment {
    pub frames: Range<usize>,
    pub pitch: f32,
    pub midi_pitch: u8,
    pub deviation: f32,
    pub vibrato: bool,
    pub octave_glitch: bool,
    reattack_before: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpanEnd {
    Release,
    Reattack,
}

fn peak(values: &[f32]) -> f32 {
    values.iter().copied().fold(0.0_f32, f32::max)
}

fn weighted_median(vals: &[f32], weights: &[f32]) -> f32 {
    if vals.is_empty() {
        return 0.0;
    }
    let mut pairs: Vec<(f32, f32)> = vals.iter().copied().zip(weights.iter().copied()).collect();
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let total: f32 = pairs.iter().map(|&(_, w)| w).sum();
    if total <= 1e-12 {
        return pairs[pairs.len() / 2].0;
    }
    let half = total * 0.5;
    let mut acc = 0.0_f32;
    for &(v, w) in &pairs {
        acc += w;
        if acc >= half {
            return v;
        }
    }
    pairs[pairs.len() - 1].0
}

/// Stability- and energy-weighted plateau pitch estimator: strongly downweights onset scoops,
/// legato glides, loud consonant bursts, and weak breath tails so notes reflect the steady vocal plateau.
fn stable_pitch(pitch: &[f32], energy: &[f32]) -> f32 {
    let n = pitch.len();
    if n == 0 {
        return 0.0;
    }
    if n <= 3 {
        return pitch.iter().sum::<f32>() / n as f32;
    }
    let margin = (n / 10).clamp(1, 4).min((n - 1) / 2);
    let peak_rms = peak(&energy[margin..(n - margin).min(energy.len())]).max(1e-4);
    let tail_start = margin + ((n - 2 * margin) * 65 / 100);
    let mut vals = Vec::with_capacity(n - 2 * margin);
    let mut weights = Vec::with_capacity(n - 2 * margin);
    for k in margin..(n - margin) {
        let prev = pitch[k.saturating_sub(1)];
        let next = pitch[(k + 1).min(n - 1)];
        let slope = 0.5 * (next - prev);
        let rms = energy.get(k).copied().unwrap_or(0.05).max(1e-4);
        let rel_rms = (rms / peak_rms).clamp(0.05, 1.0);
        // Linear energy weighting prevents a brief loud syllable attack from overriding
        // a longer steady vowel plateau, while downweighting fading release tails.
        let mut energy_w = if rel_rms < 0.35 {
            rel_rms * 0.4
        } else {
            rel_rms
        };
        if k >= tail_start && rel_rms < 0.72 {
            energy_w *= 0.35;
        }
        let w = energy_w / (1.0 + (slope.abs() / 0.10).powi(2));
        vals.push(pitch[k]);
        weights.push(w);
    }
    weighted_median(&vals, &weights)
}

/// Detect whether a short leading fragment is a vocal onset scoop gliding into `next_center`
/// rather than a distinct held note.
fn is_onset_scoop(seg_pitch: &[f32], next_center: f32) -> bool {
    let n = seg_pitch.len();
    if n > 13 {
        return false;
    }
    if n < 4 {
        return true;
    }
    let mut flat_frames = 0usize;
    for k in 1..(n - 1) {
        let slope = 0.5 * (seg_pitch[k + 1] - seg_pitch[k - 1]).abs();
        if slope < 0.065 {
            flat_frames += 1;
        }
    }
    let edge = n.min(3);
    let start_p = seg_pitch[..edge].iter().sum::<f32>() / edge as f32;
    let end_p = seg_pitch[(n - edge)..].iter().sum::<f32>() / edge as f32;
    let start_dist = (next_center - start_p).abs();
    let end_dist = (next_center - end_p).abs();
    let moves_toward_next = end_dist + 0.35 < start_dist && end_dist < start_dist * 0.65;
    let flat_ratio = flat_frames as f32 / n as f32;
    flat_frames < 4 || (moves_toward_next && flat_frames <= 6 && flat_ratio < 0.48)
}

/// Detect whether a short interior fragment is a monotonic portamento bridge between two
/// steady notes rather than a held passing note.
fn is_portamento_bridge(seg_pitch: &[f32], left_center: f32, right_center: f32) -> bool {
    let n = seg_pitch.len();
    if n > 14 {
        return false;
    }
    if n < 3 {
        return true;
    }
    let lo = left_center.min(right_center);
    let hi = left_center.max(right_center);
    if hi - lo < 1.5 {
        return false;
    }
    let edge = n.min(3);
    let start_p = seg_pitch[..edge].iter().sum::<f32>() / edge as f32;
    let end_p = seg_pitch[(n - edge)..].iter().sum::<f32>() / edge as f32;
    let mid_p = seg_pitch[n / 2];
    if !(lo..=hi).contains(&mid_p) {
        return false;
    }
    let monotonic =
        (right_center - left_center) * (end_p - start_p) > 0.0 && (end_p - start_p).abs() >= 0.7;
    let mut flat_frames = 0usize;
    for k in 1..(n - 1) {
        if 0.5 * (seg_pitch[k + 1] - seg_pitch[k - 1]).abs() < 0.065 {
            flat_frames += 1;
        }
    }
    monotonic && flat_frames < 4
}

/// Detect whether a short trailing fragment at the end of a voiced run is a breath release
/// fall-off (fading amplitude + sagging pitch into silence) rather than a distinct note.
fn is_release_tail(
    tail_pitch: &[f32],
    tail_energy: &[f32],
    prev_center: f32,
    prev_energy: &[f32],
) -> bool {
    let n = tail_pitch.len();
    if n > 18 || prev_energy.is_empty() || tail_energy.is_empty() {
        return false;
    }
    if n < 3 {
        return true;
    }
    let prev_rms = prev_energy.iter().sum::<f32>() / prev_energy.len() as f32;
    let tail_rms = tail_energy.iter().sum::<f32>() / tail_energy.len() as f32;
    if prev_rms <= 1e-6 || tail_rms >= prev_rms * 0.72 {
        return false;
    }
    let mut flat_frames = 0usize;
    for k in 1..(n - 1) {
        if 0.5 * (tail_pitch[k + 1] - tail_pitch[k - 1]).abs() < 0.065 {
            flat_frames += 1;
        }
    }
    let tail_center = stable_pitch(tail_pitch, tail_energy);
    let small_downward_sag = tail_center < prev_center && (prev_center - tail_center) <= 1.25;
    (tail_rms < prev_rms * 0.55 && flat_frames < 5)
        || (tail_rms < prev_rms * 0.45 && tail_center < prev_center)
        || (small_downward_sag && tail_rms < prev_rms * 0.72 && n <= 18)
}

fn attack_strength(energy: &[f32], i: usize) -> f32 {
    let before = peak(&energy[i.saturating_sub(14)..i]);
    let after = peak(&energy[i + 1..(i + 15).min(energy.len())]);
    1.0 - energy[i] / before.min(after).max(1e-8)
}

/// Repair any brief isolated 12-semitone excursion that returns to the same register without a new attack.
fn repair_octaves(track: &mut [f32], energy: &[f32]) -> Vec<usize> {
    let mut repaired = Vec::new();
    for i in 1..track.len() {
        let delta = track[i] - track[i - 1];
        if (delta.abs() - 12.0).abs() > 0.9 || attack_strength(energy, i) > 0.5 {
            continue;
        }
        let mut end = i + 1;
        while end < track.len() && end - i < 8 && (track[end] - track[i]).abs() < 1.0 {
            end += 1;
        }
        if end < track.len() && (track[end] - track[i - 1]).abs() < 0.8 {
            for p in &mut track[i..end] {
                *p -= delta.signum() * 12.0;
            }
            repaired.push(i);
        }
    }
    repaired
}

/// Exact 1D piecewise-constant DP pitch segmentation over a single syllable span.
///
/// Minimizes `sum(SSE_k) + lambda * (K - 1)` using `f64` shifted prefix sums (zero cancellation),
/// naturally detecting middle pitch excursions (e.g. `54 -> 55 -> 58 -> 55` or `A -> B -> A`)
/// that top-down binary splits miss, while rejecting vibrato, onset scoops, and portamento bridges.
fn segment_pitch_dp(
    pitch: &[f32],
    energy: &[f32],
    end_kind: SpanEnd,
    preset: TranscriptionSensitivity,
    min_seg: usize,
) -> Vec<(usize, usize)> {
    let n = pitch.len();
    if n < 2 * min_seg {
        return vec![(0, n)];
    }

    let p0 = f64::from(pitch[0]);
    let mut sum1 = vec![0.0_f64; n + 1];
    let mut sum2 = vec![0.0_f64; n + 1];
    for (i, &p) in pitch.iter().enumerate() {
        let x = f64::from(p) - p0;
        sum1[i + 1] = sum1[i] + x;
        sum2[i + 1] = sum2[i] + x * x;
    }

    let sse = |l: usize, r: usize| -> f64 {
        let len = (r - l) as f64;
        let s1 = sum1[r] - sum1[l];
        let s2 = sum2[r] - sum2[l];
        (s2 - (s1 * s1) / len).max(0.0)
    };

    let lambda = match preset {
        TranscriptionSensitivity::Gentle => 8.0_f64,
        TranscriptionSensitivity::Balanced => 5.6_f64,
        TranscriptionSensitivity::Sensitive => 3.8_f64,
    };

    let stride = if n > 1200 { 2 } else { 1 };
    let mut dp = vec![f64::INFINITY; n + 1];
    let mut prev = vec![0usize; n + 1];
    dp[0] = -lambda;

    for r in min_seg..=n {
        let mut best_cost = sse(0, r);
        let mut best_l = 0usize;
        if r >= 2 * min_seg {
            let max_l = r - min_seg;
            let mut l = min_seg;
            while l <= max_l {
                if dp[l].is_finite() {
                    let cand = dp[l] + lambda + sse(l, r);
                    if cand < best_cost {
                        best_cost = cand;
                        best_l = l;
                    }
                }
                l += stride;
            }
        }
        dp[r] = best_cost;
        prev[r] = best_l;
    }

    let mut spans = Vec::new();
    let mut cur = n;
    while cur > 0 {
        let l = prev[cur];
        spans.push((l, cur));
        cur = l;
    }
    spans.reverse();

    // A forced cut is also a fresh syllable. Recheck its leading glide.
    while spans.len() >= 2 {
        let (s0, e0) = spans[0];
        let (s1, e1) = spans[1];
        let next_center = stable_pitch(&pitch[s1..e1], &energy[s1..e1]);
        if is_onset_scoop(&pitch[s0..e0], next_center) {
            spans[1].0 = s0;
            spans.remove(0);
        } else {
            break;
        }
    }

    // 1b. Absorb trailing vocal breath-release sag into the preceding sustained note
    if end_kind == SpanEnd::Release {
        while spans.len() >= 2 {
            let last = spans.len() - 1;
            let (sp, ep) = spans[last - 1];
            let (st, et) = spans[last];
            let prev_center = stable_pitch(&pitch[sp..ep], &energy[sp..ep]);
            if is_release_tail(
                &pitch[st..et],
                &energy[st..et],
                prev_center,
                &energy[sp..ep],
            ) {
                spans[last - 1].1 = et;
                spans.pop();
            } else {
                break;
            }
        }
    }

    // 2. Absorb monotonic interior portamento bridges
    let mut idx = 1;
    while idx + 1 < spans.len() {
        let (sl, el) = spans[idx - 1];
        let (sm, em) = spans[idx];
        let (sr, er) = spans[idx + 1];
        if is_portamento_bridge(
            &pitch[sm..em],
            stable_pitch(&pitch[sl..el], &energy[sl..el]),
            stable_pitch(&pitch[sr..er], &energy[sr..er]),
        ) {
            let mid = (sm + em) / 2;
            spans[idx - 1].1 = mid;
            spans[idx + 1].0 = mid;
            spans.remove(idx);
        } else {
            idx += 1;
        }
    }

    // 3. Merge oscillating vibrato half-cycles and sub-threshold pitch drift within the same syllable
    let min_step = preset.pitch_change_st().max(0.65);
    loop {
        let mut merged_any = false;
        let mut k = 0;
        while k + 2 < spans.len() {
            let (s0, e0) = spans[k];
            let (s1, e1) = spans[k + 1];
            let (s2, e2) = spans[k + 2];
            let p0 = stable_pitch(&pitch[s0..e0], &energy[s0..e0]);
            let p1 = stable_pitch(&pitch[s1..e1], &energy[s1..e1]);
            let p2 = stable_pitch(&pitch[s2..e2], &energy[s2..e2]);
            let short = (e0 - s0) <= 16 && (e1 - s1) <= 16 && (e2 - s2) <= 16;
            let oscillates = (p1 - p0).abs() <= 1.45
                && (p2 - p1).abs() <= 1.45
                && (p2 - p0).abs() <= 0.55
                && (p1 - p0) * (p2 - p1) < 0.0;
            if short && oscillates {
                spans[k].1 = e2;
                spans.drain((k + 1)..=(k + 2));
                merged_any = true;
            } else {
                k += 1;
            }
        }
        let mut k = 0;
        while k + 1 < spans.len() {
            let (s0, e0) = spans[k];
            let (s1, e1) = spans[k + 1];
            let p0 = stable_pitch(&pitch[s0..e0], &energy[s0..e0]);
            let p1 = stable_pitch(&pitch[s1..e1], &energy[s1..e1]);
            if (p1 - p0).abs() < min_step {
                spans[k].1 = e1;
                spans.remove(k + 1);
                merged_any = true;
            } else {
                k += 1;
            }
        }
        if !merged_any {
            break;
        }
    }

    spans
}

fn segment_voiced_run(
    pitch: &[f32],
    flux: &[f32],
    energy: &[f32],
    preset: TranscriptionSensitivity,
) -> Vec<(usize, usize, bool)> {
    let n = pitch.len();
    let (min_seg, dip_thresh) = match preset {
        TranscriptionSensitivity::Gentle => (11usize, 0.44_f32),
        TranscriptionSensitivity::Balanced => (9, 0.36),
        TranscriptionSensitivity::Sensitive => (6, 0.28),
    };

    // 1. Detect clear syllable re-attacks (same-pitch or new-pitch amplitude valleys)
    let mut reattacks: Vec<(f32, usize)> = Vec::new();
    if n > 2 * min_seg {
        for i in min_seg..(n - min_seg) {
            if !(energy[i] <= energy[i - 1] && energy[i] < energy[i + 1]) {
                continue;
            }
            let dip = attack_strength(energy, i);
            // Keep shallow re-attacks only with a second independent cue.
            // Check for a stable unison on either side to avoid splitting glides.
            let attack = peak(&flux[i.saturating_sub(2)..(i + 4).min(n)]);
            let unison = (pitch[i - 4] - pitch[i + 4]).abs() < 0.4;
            if dip >= dip_thresh
                || (unison
                    && dip >= 0.45 * dip_thresh
                    && attack >= humfolio_core::POLICY.spectral_flux)
            {
                reattacks.push((dip + attack.min(0.5) * 0.15, i));
            }
        }
    }
    reattacks.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut blocked = vec![false; n];
    let mut forced_cuts = vec![0usize, n];
    for (_, i) in reattacks {
        if blocked[i] {
            continue;
        }
        // Reject a leading valley caused by an onset vocal scoop rather than a distinct syllable
        let right_end = (i + 25).min(n);
        let right_center = stable_pitch(&pitch[i..right_end], &energy[i..right_end]);
        if i <= 13 && is_onset_scoop(&pitch[..i], right_center) {
            continue;
        }
        forced_cuts.push(i);
        blocked[i.saturating_sub(min_seg - 1)..(i + min_seg).min(n)].fill(true);
    }
    forced_cuts.sort_unstable();

    // 2. Within each syllable span, split genuine pitch-plateau changes via 1D DP segmentation
    let mut spans = Vec::new();
    for pair in forced_cuts.windows(2) {
        let (a0, b0) = (pair[0], pair[1]);
        let end_kind = if b0 == n {
            SpanEnd::Release
        } else {
            SpanEnd::Reattack
        };
        for (idx, (s, e)) in
            segment_pitch_dp(&pitch[a0..b0], &energy[a0..b0], end_kind, preset, min_seg)
                .into_iter()
                .enumerate()
        {
            spans.push((a0 + s, a0 + e, idx == 0));
        }
    }
    spans
}

/// Detect a dominant 7-note diatonic scale from confident (non-boundary) sung notes only.
/// Returns `Some(scale_mask)` when confident notes strongly agree on a diatonic collection
/// (>= 82% of confident duration in-scale), so chromatic / atonal melodies remain untouched.
fn confident_diatonic_mask(segments: &[Segment], weights: &[f32]) -> Option<u16> {
    if segments.len() < 6 {
        return None;
    }
    const MAJOR_INTERVALS: [u8; 7] = [0, 2, 4, 5, 7, 9, 11];
    let mut pc_w = [0.0_f64; 12];
    let mut total_w = 0.0_f64;
    let mut confident_count = 0usize;
    for (seg, &w) in segments.iter().zip(weights.iter()) {
        let nearest = seg.pitch.round();
        if (seg.pitch - nearest).abs() <= 0.28 {
            let pc = (nearest.clamp(0.0, 127.0) as u8 % 12) as usize;
            pc_w[pc] += f64::from(w);
            total_w += f64::from(w);
            confident_count += 1;
        }
    }
    if confident_count < 4 || total_w <= 1e-6 {
        return None;
    }
    let mut best_mask = 0u16;
    let mut best_in = 0.0_f64;
    for tonic in 0..12u8 {
        let mut mask = 0u16;
        let mut in_w = 0.0_f64;
        for &iv in &MAJOR_INTERVALS {
            let pc = (tonic + iv) % 12;
            mask |= 1u16 << pc;
            in_w += pc_w[pc as usize];
        }
        if in_w > best_in {
            best_in = in_w;
            best_mask = mask;
        }
    }
    if best_in / total_w >= 0.82 {
        Some(best_mask)
    } else {
        None
    }
}

/// Second pass: estimate uniform tuning, break quarter-tone boundary ties cleanly, and resolve adjacent unisons.
/// Confident chromatic notes (`|pitch - round(pitch)| < 0.28`) are never altered (`I-03`).
fn resolve_midi_pitches(segments: &mut Vec<Segment>) {
    if segments.is_empty() {
        return;
    }
    let weights: Vec<f32> = segments
        .iter()
        .map(|s| (s.frames.len() as f32).clamp(6.0, 120.0))
        .collect();

    // 1. Uniform concert-pitch tuning calibration (only when singer has strong global offset R >= 0.65)
    if segments.len() >= 4 {
        let mut cos_s = 0.0_f64;
        let mut sin_s = 0.0_f64;
        let mut w_sum = 0.0_f64;
        for (seg, &w) in segments.iter().zip(weights.iter()) {
            let theta = std::f64::consts::TAU * f64::from(seg.pitch);
            cos_s += f64::from(w) * theta.cos();
            sin_s += f64::from(w) * theta.sin();
            w_sum += f64::from(w);
        }
        if w_sum > 1e-6 {
            let r = cos_s.hypot(sin_s) / w_sum;
            let delta = sin_s.atan2(cos_s) / std::f64::consts::TAU;
            if r >= 0.65 && delta.abs() >= 0.08 {
                for seg in segments.iter_mut() {
                    seg.pitch -= delta as f32;
                }
            }
        }
    }

    let scale_mask = confident_diatonic_mask(segments, &weights);
    let round_pitch = |p: f32| -> u8 {
        let nearest = p.round().clamp(0.0, 127.0) as u8;
        if let Some(mask) = scale_mask {
            let dist = (p - f32::from(nearest)).abs();
            // Only break genuine quarter-tone boundary ambiguities (within 22 cents of midpoint)
            // when exactly one neighboring semitone belongs to the confident diatonic scale.
            if dist >= 0.28 {
                let lo = p.floor().clamp(0.0, 127.0) as u8;
                let hi = p.ceil().clamp(0.0, 127.0) as u8;
                let lo_in = (mask & (1u16 << (lo % 12))) != 0;
                let hi_in = (mask & (1u16 << (hi % 12))) != 0;
                if lo_in && !hi_in {
                    return lo;
                }
                if hi_in && !lo_in {
                    return hi;
                }
            }
        }
        nearest
    };

    // 2. Consecutive near-unison consistency
    let mut i = 0;
    while i < segments.len() {
        let mut j = i + 1;
        let mut g_lo = segments[i].pitch;
        let mut g_hi = segments[i].pitch;
        while j < segments.len()
            && (segments[j].pitch - segments[j - 1].pitch).abs() <= 0.38
            && g_hi.max(segments[j].pitch) - g_lo.min(segments[j].pitch) <= 0.55
        {
            g_lo = g_lo.min(segments[j].pitch);
            g_hi = g_hi.max(segments[j].pitch);
            j += 1;
        }
        if j - i >= 2 {
            let mut w_tot = 0.0_f32;
            let mut p_tot = 0.0_f32;
            for k in i..j {
                w_tot += weights[k];
                p_tot += weights[k] * segments[k].pitch;
            }
            let group_pitch = if w_tot > 1e-6 {
                p_tot / w_tot
            } else {
                segments[i].pitch
            };
            let shared_midi = round_pitch(group_pitch);
            for seg in &mut segments[i..j] {
                seg.midi_pitch = shared_midi;
            }
        } else {
            segments[i].midi_pitch = round_pitch(segments[i].pitch);
        }
        i = j;
    }

    // 3. Merge contiguous same-pitch segments that were split only by pitch-DP (no re-attack or gap).
    let mut merged: Vec<Segment> = Vec::with_capacity(segments.len());
    for seg in segments.drain(..) {
        if let Some(prev) = merged.last_mut() {
            if !seg.reattack_before
                && prev.frames.end == seg.frames.start
                && prev.midi_pitch == seg.midi_pitch
            {
                let w1 = prev.frames.len() as f32;
                let w2 = seg.frames.len() as f32;
                prev.frames.end = seg.frames.end;
                prev.pitch = (prev.pitch * w1 + seg.pitch * w2) / (w1 + w2).max(1.0);
                prev.deviation = prev.deviation.min(seg.deviation);
                prev.vibrato |= seg.vibrato;
                prev.octave_glitch |= seg.octave_glitch;
                continue;
            }
        }
        merged.push(seg);
    }
    *segments = merged;
}

pub(super) fn segment(
    frames: &[Option<f32>],
    energy: &[f32],
    flux: &[f32],
    preset: TranscriptionSensitivity,
) -> Vec<Segment> {
    let mut segments = Vec::new();
    let mut i = 0;
    while i < frames.len() {
        if frames[i].is_none() {
            i += 1;
            continue;
        }
        let start = i;
        let mut pitch = Vec::new();
        while let Some(Some(p)) = frames.get(i) {
            pitch.push(*p);
            i += 1;
        }
        if pitch.len() < preset.min_note_frames() {
            continue;
        }
        let rms = &energy[start..i];
        let glitches = repair_octaves(&mut pitch, rms);
        let spans = segment_voiced_run(&pitch, &flux[start..i], rms, preset);
        for (a, b, reattack_before) in spans {
            if b.saturating_sub(a) < preset.min_note_frames().min(6) {
                continue;
            }
            let sub_p = &pitch[a..b];
            let sub_r = &rms[a..b];
            let center = stable_pitch(sub_p, sub_r);
            let mut lead = ((b - a) / 6).min(7);
            let max_lead = ((b - a) / 2).min(18);
            while lead < max_lead && (sub_p[lead] - center).abs() > 0.75 {
                let next_d = (sub_p[(lead + 1).min(b - a - 1)] - center).abs();
                if next_d + 0.02 < (sub_p[lead] - center).abs() {
                    lead += 1;
                } else {
                    break;
                }
            }
            let tail = ((b - a) / 6).min(7);
            let core_end = (b - a).saturating_sub(tail).max(lead + 1).min(b - a);
            let core = &sub_p[lead..core_end];
            let variance =
                core.iter().map(|p| (p - center).powi(2)).sum::<f32>() / core.len().max(1) as f32;
            let mut side = 0.0_f32;
            let mut reversals = 0usize;
            for &p in core {
                if (p - center).abs() > 0.28 {
                    let next = (p - center).signum();
                    if side * next < 0.0 {
                        reversals += 1;
                    }
                    side = next;
                }
            }
            segments.push(Segment {
                frames: (start + a)..(start + b),
                pitch: center,
                midi_pitch: center.round().clamp(0.0, 127.0) as u8,
                deviation: variance.sqrt(),
                vibrato: reversals >= 3,
                octave_glitch: glitches.iter().any(|f| (a..b).contains(f)),
                reattack_before,
            });
        }
    }
    resolve_midi_pitches(&mut segments);
    segments
}
