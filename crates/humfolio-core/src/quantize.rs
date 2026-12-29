#![forbid(unsafe_code)]

//! Acoustic doubt extraction, tempo/meter/downbeat/pickup estimation, DP quantization,
//! and holdout-onset `BeatMap` residual quality control (`WP-06 / 02 §7.2-7.3`).

use serde::{Deserialize, Serialize};

use crate::{
    BeatAnchor, BeatMap, DoubtReason, Draft, ErrorCode, HumfolioError, KeySignature, Meter,
    RawNote, Result, ScoreNote, MAX_BPM, MAX_MIDI_PITCH, MIN_BPM, SAMPLE_RATE, TICKS_PER_QUARTER,
};

/// Options controlling tempo/meter estimation and manual overrides (`01 R03 / R06`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuantizeOptions {
    pub override_bpm: Option<u16>,
    pub override_meter: Option<Meter>,
    /// User tap timestamps in 48 kHz project frames (`>= 4` taps overrides automatic tempo).
    #[serde(default)]
    pub tap_frames: Vec<u64>,
    /// Explicit first downbeat frame chosen by user (`01 R06`).
    pub first_downbeat_frame: Option<u64>,
    /// Prefer 16th-note grid (120 ticks) over 8th-note grid (240 ticks) when fit improves.
    pub allow_sixteenth_grid: bool,
}

/// Output of acoustic analysis + quantization pipeline.
#[derive(Clone, Debug)]
pub struct QuantizeOutput {
    pub draft: Draft,
    pub estimated_bpm: u16,
    pub candidate_bpms: Vec<u16>,
    pub estimated_meter: Meter,
    pub beat_anchors: Vec<BeatAnchor>,
    pub residual_p95_ms: Option<f64>,
}

/// Annotate 4 canonical acoustic difficulty patterns WITHOUT silently altering pitches (`I-03 / 02 §7.2`):
/// 1. Suspected vibrato split (oscillating <= 1 semitone, tiny gap < 40 ms)
/// 2. Repeated same-pitch notes with clear gap -> kept separate (NO silent merge)
/// 3. Portamento/grace glide (< 90 ms stepping into sustained stable note)
/// 4. Brief octave jump (isolated 12-semitone spike returning immediately)
pub fn annotate_acoustic_doubts(raw_notes: &mut [RawNote]) {
    if raw_notes.len() < 2 {
        return;
    }
    let gap_40ms = SAMPLE_RATE * 40 / 1000;
    let dur_90ms = SAMPLE_RATE * 90 / 1000;
    let dur_220ms = SAMPLE_RATE * 220 / 1000;

    // 1. Vibrato split detection: >= 3 adjacent short notes oscillating within +/- 1 semitone with continuous energy
    let mut i = 0;
    while i + 2 < raw_notes.len() {
        let a = &raw_notes[i];
        let b = &raw_notes[i + 1];
        let c = &raw_notes[i + 2];
        let gap1 = b.start_frame.saturating_sub(a.end_frame);
        let gap2 = c.start_frame.saturating_sub(b.end_frame);
        let dur_a = a.end_frame.saturating_sub(a.start_frame);
        let dur_b = b.end_frame.saturating_sub(b.start_frame);
        let dur_c = c.end_frame.saturating_sub(c.start_frame);
        let d_ab = a.midi_pitch.abs_diff(b.midi_pitch);
        let d_bc = b.midi_pitch.abs_diff(c.midi_pitch);
        let d_ac = a.midi_pitch.abs_diff(c.midi_pitch);
        if gap1 <= gap_40ms
            && gap2 <= gap_40ms
            && dur_a <= dur_220ms
            && dur_b <= dur_220ms
            && dur_c <= dur_220ms
            && d_ab <= 1
            && d_bc <= 1
            && d_ac == 0
            && d_ab > 0
        {
            for item in &mut raw_notes[i..=i + 2] {
                push_unique(&mut item.doubt_reasons, DoubtReason::SuspectedVibratoSplit);
            }
            i += 3;
            continue;
        }
        i += 1;
    }

    // 2. Portamento / grace-note transition & 3. Octave jump detection
    for idx in 0..raw_notes.len() {
        let dur = raw_notes[idx]
            .end_frame
            .saturating_sub(raw_notes[idx].start_frame);
        if idx + 1 < raw_notes.len() {
            let next_dur = raw_notes[idx + 1]
                .end_frame
                .saturating_sub(raw_notes[idx + 1].start_frame);
            let gap = raw_notes[idx + 1]
                .start_frame
                .saturating_sub(raw_notes[idx].end_frame);
            let step = raw_notes[idx]
                .midi_pitch
                .abs_diff(raw_notes[idx + 1].midi_pitch);
            if dur <= dur_90ms
                && next_dur >= dur_220ms
                && gap <= gap_40ms
                && (1..=2).contains(&step)
            {
                push_unique(
                    &mut raw_notes[idx].doubt_reasons,
                    DoubtReason::SplitConflict,
                );
            }
        }
        // Brief isolated octave spike returning immediately to original register
        if idx > 0 && idx + 1 < raw_notes.len() && dur <= dur_220ms {
            let prev_p = raw_notes[idx - 1].midi_pitch;
            let cur_p = raw_notes[idx].midi_pitch;
            let next_p = raw_notes[idx + 1].midi_pitch;
            if prev_p.abs_diff(cur_p) == 12 && next_p.abs_diff(cur_p) == 12 {
                push_unique(&mut raw_notes[idx].doubt_reasons, DoubtReason::OctaveJump);
            }
        }
    }
}

/// Estimate tempo (50–180 BPM) + half/double-time candidates from IOIs or user taps (`02 §7.3`).
pub fn estimate_bpm_candidates(raw_notes: &[RawNote], tap_frames: &[u64]) -> (u16, Vec<u16>) {
    if tap_frames.len() >= 4 {
        let mut diffs: Vec<f64> = tap_frames
            .windows(2)
            .filter_map(|w| (w[1] > w[0]).then_some((w[1] - w[0]) as f64 / SAMPLE_RATE as f64))
            .collect();
        if !diffs.is_empty() {
            diffs.sort_by(f64::total_cmp);
            let med = diffs[diffs.len() / 2];
            if med > 0.05 {
                let bpm = (60.0 / med)
                    .round()
                    .clamp(f64::from(MIN_BPM), f64::from(MAX_BPM)) as u16;
                return (bpm, half_double_candidates(bpm));
            }
        }
    }

    // Duration-weighted IOI histogram across adjacent & skip-1 note onsets
    // Weighting by `dt.clamp(0.20, 1.20)` prevents a short burst of fast notes from
    // hijacking the tempo established by longer phrase intervals.
    let mut scores = [0.0f64; 181];
    for i in 0..raw_notes.len() {
        for j in (i + 1)..=(i + 2).min(raw_notes.len().saturating_sub(1)) {
            if raw_notes[j].start_frame <= raw_notes[i].start_frame {
                continue;
            }
            let dt =
                (raw_notes[j].start_frame - raw_notes[i].start_frame) as f64 / SAMPLE_RATE as f64;
            if !(0.14..=2.4).contains(&dt) {
                continue;
            }
            let dur_w = dt.clamp(0.20, 1.20);
            let pair_w = if j == i + 1 { 1.0 } else { 0.65 };
            for (mult, weight) in [(0.5, 0.55), (1.0, 1.3), (2.0, 0.85)] {
                let beat_sec = dt / mult;
                let bpm = 60.0 / beat_sec;
                if bpm >= f64::from(MIN_BPM) && bpm <= f64::from(MAX_BPM) {
                    let center = bpm.round() as usize;
                    for d in -2isize..=2 {
                        let k = (center as isize + d) as usize;
                        if (MIN_BPM as usize..=MAX_BPM as usize).contains(&k) {
                            let g = (-(d as f64).powi(2) / 2.0).exp();
                            scores[k] += dur_w * pair_w * weight * g;
                        }
                    }
                }
            }
        }
    }

    // Perceptual human humming tempo weighting centered around 114 BPM (prevents slow half-time lock)
    for (bpm, s) in scores.iter_mut().enumerate().skip(MIN_BPM as usize) {
        let oct = (bpm as f64 / 114.0).log2();
        let perceptual = 0.52 + 0.48 * (-(oct / 0.50).powi(2)).exp();
        *s = (*s) * perceptual + 0.05 * (-(oct / 0.5).powi(2)).exp();
    }

    let best_hist = (MIN_BPM as usize..=MAX_BPM as usize)
        .max_by(|&a, &b| scores[a].total_cmp(&scores[b]))
        .unwrap_or(96) as u16;

    // Refine among strong IOI peaks (>= 45% of peak mass) & their exact half/double-time multiples
    let best_bpm = if raw_notes.len() >= 4 {
        let max_hist = scores[best_hist as usize].max(1e-6);
        let mut peaks: Vec<usize> = (MIN_BPM as usize..=MAX_BPM as usize)
            .filter(|&k| {
                scores[k] >= max_hist * 0.45
                    && (k == MIN_BPM as usize || scores[k] >= scores[k - 1])
                    && (k == MAX_BPM as usize || scores[k] >= scores[k + 1])
            })
            .collect();
        peaks.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
        peaks.truncate(4);
        if peaks.is_empty() {
            peaks.push(best_hist as usize);
        }
        let mut cands = Vec::new();
        for p in peaks {
            let p16 = p as u16;
            cands.push(p16);
            if p16 * 2 <= MAX_BPM {
                cands.push(p16 * 2);
            }
            if p16 / 2 >= MIN_BPM {
                cands.push(p16 / 2);
            }
        }
        cands.sort_unstable();
        cands.dedup();
        cands
            .into_iter()
            .max_by(|&a, &b| {
                let sa = score_bpm_grid_fit(raw_notes, a, scores[a as usize] / max_hist);
                let sb = score_bpm_grid_fit(raw_notes, b, scores[b as usize] / max_hist);
                sa.total_cmp(&sb)
            })
            .unwrap_or(best_hist)
    } else {
        best_hist
    };
    (best_bpm, half_double_candidates(best_bpm))
}

fn score_bpm_grid_fit(raw_notes: &[RawNote], bpm: u16, norm_hist: f64) -> f64 {
    let origin = raw_notes[0].start_frame as f64;
    let grid_frames = (SAMPLE_RATE as f64) * 15.0 / f64::from(bpm); // 16th-note grid
    let mut best_fit = f64::NEG_INFINITY;
    for p in 0..8 {
        let phase = (f64::from(p) / 8.0 - 0.5) * grid_frames;
        let mut err_sq = 0.0_f64;
        let mut strong = 0.0_f64;
        let mut collisions = 0usize;
        let mut prev_slot: Option<i64> = None;
        for r in raw_notes {
            let rel = (r.start_frame as f64 - origin + phase) / grid_frames;
            let slot = rel.round() as i64;
            let err = rel - slot as f64;
            err_sq += err * err;
            if prev_slot == Some(slot) {
                collisions += 1;
            }
            prev_slot = Some(slot);
            if slot.rem_euclid(4) == 0 {
                strong += 0.34;
            } else if slot.rem_euclid(2) == 0 {
                strong += 0.22;
            }
        }
        let n = raw_notes.len() as f64;
        let rmse = (err_sq / n).sqrt();
        let oct = (f64::from(bpm) / 116.0).log2();
        let prior = -0.35 * oct * oct;
        let fit =
            -2.1 * rmse + (strong / n) - 0.70 * (collisions as f64) + 0.55 * norm_hist + prior;
        if fit > best_fit {
            best_fit = fit;
        }
    }
    best_fit
}

fn half_double_candidates(bpm: u16) -> Vec<u16> {
    let mut cands = vec![bpm];
    if bpm / 2 >= MIN_BPM {
        cands.push(bpm / 2);
    }
    if bpm * 2 <= MAX_BPM {
        cands.push(bpm * 2);
    }
    cands.sort_unstable();
    cands.dedup();
    cands
}

/// Quantize `RawNote`s into a single-voice `Draft` + validated `BeatMap` anchors (`WP-06`).
pub fn quantize_raw_notes(
    project_id: &str,
    draft_id: &str,
    clip_id: &str,
    raw_notes_in: &[RawNote],
    opts: &QuantizeOptions,
) -> Result<QuantizeOutput> {
    if raw_notes_in.is_empty() {
        return Err(HumfolioError::new(
            ErrorCode::NoVoice,
            "cannot quantize empty note list",
        ));
    }

    let mut raw = raw_notes_in.to_vec();
    raw.sort_by_key(|n| n.start_frame);
    annotate_acoustic_doubts(&mut raw);

    let (est_bpm, candidate_bpms) = estimate_bpm_candidates(&raw, &opts.tap_frames);
    // Prefer the equivalent double-time pulse when multiple attacks would be
    // forced into the same sixteenth. Explicit tap/count-in tempos always win.
    let mut bpm = opts.override_bpm.unwrap_or(est_bpm).clamp(MIN_BPM, MAX_BPM);
    if opts.allow_sixteenth_grid
        && opts.override_bpm.is_none()
        && opts.tap_frames.len() < 4
        && bpm * 2 <= MAX_BPM
    {
        let grid_frames = SAMPLE_RATE * 15 / u64::from(bpm);
        let crowded = raw
            .windows(2)
            .filter(|w| w[1].start_frame - w[0].start_frame < grid_frames)
            .take(2)
            .count();
        if crowded == 2 {
            bpm *= 2;
        }
    }

    // Compare 4/4 vs 3/4 meter using phrase-accent alignment score
    let meter = opts
        .override_meter
        .unwrap_or_else(|| estimate_meter(&raw, bpm));

    let frames_per_beat = (SAMPLE_RATE as f64) * 60.0 / f64::from(bpm);
    let grid_ticks: u64 = if opts.allow_sixteenth_grid { 120 } else { 240 };
    let frames_per_grid = frames_per_beat * (grid_ticks as f64) / (TICKS_PER_QUARTER as f64);

    // First note origin (keep pre-first-note silence out of leading whole-bar rests per 02 §7.3)
    let origin_frame = raw[0].start_frame;
    let pickup_ticks = match opts.first_downbeat_frame {
        Some(downbeat_f) if downbeat_f > origin_frame => {
            let delta_grids = ((downbeat_f - origin_frame) as f64 / frames_per_grid).round() as u64;
            (delta_grids * grid_ticks) % meter.bar_ticks()
        }
        _ => estimate_pickup_ticks(&raw, origin_frame, frames_per_beat, meter),
    };

    // DP-informed onset snapping: choose grid slot minimizing timing error + excessive syncopation
    let mut notes: Vec<ScoreNote> = Vec::with_capacity(raw.len());
    let mut prev_end_tick: u64 = 0;

    for (idx, r) in raw.iter().enumerate() {
        let rel_start_f = r.start_frame.saturating_sub(origin_frame) as f64;
        let rel_end_f = r.end_frame.saturating_sub(origin_frame) as f64;
        let ideal_start_grid = rel_start_f / frames_per_grid;
        let ideal_end_grid = rel_end_f / frames_per_grid;

        let base_g = ideal_start_grid.round().max(0.0) as u64;
        let mut best_g = base_g;
        let mut best_cost = f64::INFINITY;
        for cand_g in base_g.saturating_sub(1)..=(base_g + 1) {
            let cand_tick = cand_g * grid_ticks;
            if cand_tick < prev_end_tick {
                continue;
            }
            let err = (cand_g as f64 - ideal_start_grid).abs();
            // Mild penalty for off-beat 16th syncopation unless clearly closer
            let sync_pen = if !cand_tick.is_multiple_of(240) {
                0.12
            } else {
                0.0
            };
            let cost = err + sync_pen;
            if cost < best_cost {
                best_cost = cost;
                best_g = cand_g;
            }
        }
        let onset_tick = (best_g * grid_ticks).max(prev_end_tick);
        let actual_g = onset_tick / grid_ticks;
        let raw_dur_grids = (ideal_end_grid - actual_g as f64).round().max(1.0) as u64;
        let mut dur_tick = raw_dur_grids * grid_ticks;

        // Clamp against next note's quantized onset to maintain strict single-voice non-overlap
        if let Some(next_r) = raw.get(idx + 1) {
            let next_rel = next_r.start_frame.saturating_sub(origin_frame) as f64;
            let next_tick = (next_rel / frames_per_grid).round().max(0.0) as u64 * grid_ticks;
            if next_tick > onset_tick && onset_tick + dur_tick > next_tick {
                dur_tick = (next_tick - onset_tick).max(grid_ticks);
            }
        }

        let mut doubts = r.doubt_reasons.clone();
        // Flag potential triplet approximation when timing residual > 32% of grid unit
        let timing_err = (actual_g as f64 - ideal_start_grid).abs();
        if timing_err > 0.32 {
            push_unique(&mut doubts, DoubtReason::TripletApproximation);
        }

        prev_end_tick = onset_tick + dur_tick;
        notes.push(ScoreNote {
            event_id: if r.event_id.is_empty() {
                format!("n{}", idx + 1)
            } else {
                r.event_id.clone()
            },
            pitch: r.midi_pitch.min(MAX_MIDI_PITCH),
            onset_tick,
            duration_tick: dur_tick,
            source_event_ids: vec![r.event_id.clone()],
            source_frame_range: Some((r.start_frame, r.end_frame)),
            spelling_override: None,
            confirmed_doubt: false,
            doubt_reasons: doubts,
        });
    }

    // Build BeatMap anchors and compute holdout-onset residual P95 (`02 §7.3`)
    let (beat_anchors, residual_p95_ms) =
        build_and_validate_anchors(&raw, &notes, origin_frame, frames_per_beat);

    let draft = Draft {
        draft_id: draft_id.to_string(),
        project_id: project_id.to_string(),
        draft_rev: 1,
        base_melody_id: None,
        clip_id: clip_id.to_string(),
        meter,
        bpm,
        key_sig: KeySignature::C_MAJOR,
        pickup_ticks,
        has_beat_grid: true,
        notes,
        manual_edit_ids: Vec::new(),
    };

    Ok(QuantizeOutput {
        draft,
        estimated_bpm: bpm,
        candidate_bpms,
        estimated_meter: meter,
        beat_anchors,
        residual_p95_ms,
    })
}

/// Construct a validated `BeatMap` directly from a `QuantizeOutput` (`I-04`).
pub fn build_beat_map_from_quantize(
    map_id: String,
    project_id: String,
    melody_id: String,
    out: &QuantizeOutput,
    created_at: u64,
) -> Result<BeatMap> {
    BeatMap::new(
        map_id,
        project_id,
        melody_id,
        out.beat_anchors.clone(),
        out.residual_p95_ms,
        created_at,
    )
}

fn estimate_meter(raw: &[RawNote], bpm: u16) -> Meter {
    let fpb = (SAMPLE_RATE as f64) * 60.0 / f64::from(bpm);
    let origin = raw[0].start_frame;
    let score_for = |beats_per_bar: usize| -> f64 {
        let mut s = 0.0;
        for r in raw {
            let beat = (r.start_frame.saturating_sub(origin) as f64 / fpb).round() as usize;
            let dur_beats = (r.end_frame.saturating_sub(r.start_frame) as f64) / fpb;
            if beat.is_multiple_of(beats_per_bar) {
                s += 1.0 + dur_beats.min(2.0);
            }
        }
        s
    };
    let s4 = score_for(4) * 1.05; // slight prior for 4/4 on ties
    let s3 = score_for(3);
    if s3 > s4 {
        Meter::ThreeFour
    } else {
        Meter::FourFour
    }
}

fn estimate_pickup_ticks(
    raw: &[RawNote],
    origin_frame: u64,
    frames_per_beat: f64,
    meter: Meter,
) -> u64 {
    if raw.len() < 3 {
        return 0;
    }
    // If the first note is short (<= 0.6 beat) and the second note is markedly longer (>= 1.5x), treat beat 0 as pickup
    let d0 = raw[0].end_frame.saturating_sub(raw[0].start_frame) as f64 / frames_per_beat;
    let d1 = raw[1].end_frame.saturating_sub(raw[1].start_frame) as f64 / frames_per_beat;
    let gap01 = raw[1].start_frame.saturating_sub(origin_frame) as f64 / frames_per_beat;
    if d0 <= 0.65 && d1 >= d0 * 1.6 && (0.4..=1.2).contains(&gap01) {
        let ticks = (gap01 * TICKS_PER_QUARTER as f64 / 240.0).round() as u64 * 240;
        return ticks % meter.bar_ticks();
    }
    0
}

fn build_and_validate_anchors(
    raw: &[RawNote],
    notes: &[ScoreNote],
    origin_frame: u64,
    frames_per_beat: f64,
) -> (Vec<BeatAnchor>, Option<f64>) {
    // Pair each note's quantized tick with its observed acoustic onset frame.
    let pairs: Vec<(u64, u64)> = raw
        .iter()
        .zip(notes.iter())
        .map(|(r, n)| (n.onset_tick, r.start_frame))
        .collect();

    // Fit anchors using even-indexed points (and endpoints), validate on odd-indexed holdout onsets (`02 §7.3`)
    let mut anchors: Vec<BeatAnchor> = Vec::new();
    let mut holdouts: Vec<(u64, u64)> = Vec::new();
    for (idx, &(tick, frame)) in pairs.iter().enumerate() {
        let is_endpoint = idx == 0 || idx + 1 == pairs.len();
        if is_endpoint || idx % 2 == 0 {
            if anchors
                .last()
                .is_none_or(|prev| tick > prev.tick && frame > prev.frame)
            {
                anchors.push(BeatAnchor { tick, frame });
            }
        } else {
            holdouts.push((tick, frame));
        }
    }

    // Ensure at least 2 strictly increasing anchors using end of last note
    if anchors.len() < 2 {
        let last_tick = notes
            .last()
            .map(|n| n.onset_tick + n.duration_tick)
            .unwrap_or(480)
            .max(480);
        let last_frame = raw
            .last()
            .map(|r| r.end_frame)
            .unwrap_or(origin_frame + frames_per_beat.round() as u64)
            .max(origin_frame + 1);
        anchors = vec![
            BeatAnchor {
                tick: 0,
                frame: origin_frame,
            },
            BeatAnchor {
                tick: last_tick,
                frame: last_frame,
            },
        ];
    }

    // Compute holdout residuals in milliseconds
    let Ok(bm) = BeatMap::new(
        "tmp".into(),
        "tmp".into(),
        "tmp".into(),
        anchors.clone(),
        Some(0.0),
        0,
    ) else {
        return (anchors, None);
    };

    if holdouts.is_empty() {
        // Sparse melody (< 3 notes): cannot prove holdout residual -> keep None (Unreliable until tapped)
        return (anchors, None);
    }

    let mut residuals_ms: Vec<f64> = holdouts
        .iter()
        .filter_map(|&(t, obs_f)| {
            let pred_f = bm.frame_at(t)?;
            Some((obs_f.abs_diff(pred_f) as f64) * 1000.0 / SAMPLE_RATE as f64)
        })
        .collect();
    if residuals_ms.is_empty() {
        return (anchors, None);
    }
    residuals_ms.sort_by(f64::total_cmp);
    let p95_idx = ((residuals_ms.len() as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(residuals_ms.len() - 1);
    (anchors, Some(residuals_ms[p95_idx]))
}

fn push_unique(v: &mut Vec<DoubtReason>, r: DoubtReason) {
    if !v.contains(&r) {
        v.push(r);
    }
}
