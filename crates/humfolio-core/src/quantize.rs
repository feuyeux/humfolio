#![forbid(unsafe_code)]

//! Acoustic doubt extraction, tempo/meter/downbeat/pickup estimation, DP quantization,
//! and holdout-onset `BeatMap` residual quality control (`WP-06 / 02 §7.2-7.3`).

mod lattice;
mod phrase;

use serde::{Deserialize, Serialize};

use crate::{
    steady_tick_to_frame, Arrangement, BeatAnchor, BeatMap, DoubtReason, Draft, ErrorCode,
    HumfolioError, KeySignature, Melody, Meter, RawNote, Result, ScoreNote, MAX_BPM,
    MAX_CLIP_FRAMES, MAX_MIDI_PITCH, MAX_RELIABLE_RESIDUAL_P95_MS, MIN_BPM, SAMPLE_RATE,
    TICKS_PER_QUARTER,
};

/// A vocal take can end part way through the final bar. Only its instrumental
/// remainder may extend beyond the maximum recording length.
const MAX_MAP_FRAME: u64 = MAX_CLIP_FRAMES + 4 * 60 * SAMPLE_RATE / MIN_BPM as u64;

/// Check the entire schedule before playback, including a possible instrumental
/// tail. Persisted maps may predate these checks or a change in orchestration.
pub fn covers_follow_vocal(
    map: &BeatMap,
    melody: &Melody,
    arrangement: Option<&Arrangement>,
) -> bool {
    if !map.is_reliable_for(melody.melody_id())
        || map.project_id != melody.project_id()
        || !map
            .residual_p95_ms
            .is_some_and(|ms| (0.0..=MAX_RELIABLE_RESIDUAL_P95_MS).contains(&ms))
        || !valid_anchors(map.anchors())
    {
        return false;
    }
    let covered = |start: u64, duration: u64| {
        map.frame_at(start)
            .zip(
                start
                    .checked_add(duration)
                    .and_then(|end| map.frame_at(end)),
            )
            .is_some_and(|(a, b)| a < b)
    };
    melody
        .notes()
        .iter()
        .all(|n| covered(n.onset_tick, n.duration_tick))
        && arrangement.is_none_or(|arr| {
            arr.melody_id == melody.melody_id()
                && arr
                    .tracks
                    .iter()
                    .filter(|t| !t.muted)
                    .flat_map(|t| &t.events)
                    .all(|ev| covered(ev.onset_tick, ev.duration_tick))
        })
}

fn valid_anchors(anchors: &[BeatAnchor]) -> bool {
    anchors.len() >= 2
        && anchors.last().is_some_and(|a| a.frame <= MAX_MAP_FRAME)
        && anchors
            .windows(2)
            .all(|pair| pair[0].tick < pair[1].tick && pair[0].frame < pair[1].frame)
}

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
    if tap_frames.len() >= 4 && tap_frames.windows(2).all(|p| p[0] < p[1]) {
        let mut diffs: Vec<f64> = tap_frames
            .windows(2)
            .map(|w| (w[1] - w[0]) as f64 / SAMPLE_RATE as f64)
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
            // Expressive vocal phrasing can pull the raw IOI histogram peak several BPM away
            // from the phrase's true pulse. Search a +/- 6 BPM neighborhood around each strong peak.
            cands.extend(p16.saturating_sub(6).max(MIN_BPM)..=(p16 + 6).min(MAX_BPM));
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
            .map(|bpm| {
                let fit = score_bpm_grid_fit(raw_notes, bpm, scores[bpm as usize] / max_hist);
                (bpm, fit)
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(best_hist, |(bpm, _)| bpm)
    } else {
        best_hist
    };
    // At half time, even a jittered succession of quarter notes fits the
    // sixteenth grid. Prefer the observed pulse when the full phrase confirms
    // it. Requiring a supermajority avoids doubling an isolated fast run.
    let pulse = best_bpm * 2;
    let best_bpm = if pulse <= MAX_BPM && raw_notes.len() >= 8 {
        let period = SAMPLE_RATE * 60 / u64::from(pulse);
        let matching = raw_notes
            .windows(2)
            .filter(|p| {
                let delta = p[1].start_frame.saturating_sub(p[0].start_frame);
                delta.abs_diff(period) <= period / 8
            })
            .count();
        if matching * 5 >= (raw_notes.len() - 1) * 4 {
            pulse
        } else {
            best_bpm
        }
    } else {
        best_bpm
    };
    (best_bpm, half_double_candidates(best_bpm))
}

fn score_bpm_grid_fit(raw_notes: &[RawNote], bpm: u16, norm_hist: f64) -> f64 {
    let grid_frames = (SAMPLE_RATE as f64) * 15.0 / f64::from(bpm); // 16th-note grid
                                                                    // Split on vocal breath pauses (> 0.55 s) when scoring grid alignment so expressive
                                                                    // free-time breaths between sung phrases do not pull the tempo away from the true pulse.
    let breath_gap = (SAMPLE_RATE as f64 * 0.55) as u64;
    let mut phrases: Vec<&[RawNote]> = Vec::new();
    let mut start = 0usize;
    for i in 1..raw_notes.len() {
        if raw_notes[i]
            .start_frame
            .saturating_sub(raw_notes[i - 1].end_frame)
            > breath_gap
        {
            phrases.push(&raw_notes[start..i]);
            start = i;
        }
    }
    phrases.push(&raw_notes[start..]);

    let mut total_err_sq = 0.0_f64;
    let mut total_strong = 0.0_f64;
    let mut total_collisions = 0usize;
    for phrase in phrases {
        let origin = phrase[0].start_frame as f64;
        let mut best_p_score = f64::NEG_INFINITY;
        let mut best_tuple = (0.0_f64, 0.0_f64, 0usize);
        for p in 0..8 {
            let phase = (f64::from(p) / 8.0 - 0.5) * grid_frames;
            let mut err_sq = 0.0_f64;
            let mut strong = 0.0_f64;
            let mut collisions = 0usize;
            let mut prev_slot: Option<i64> = None;
            for r in phrase {
                let rel = (r.start_frame as f64 - origin + phase) / grid_frames;
                let slot = rel.round() as i64;
                let err = rel - slot as f64;
                err_sq += err * err;
                if prev_slot == Some(slot) {
                    collisions += 1;
                }
                prev_slot = Some(slot);
                if slot.rem_euclid(4) == 0 {
                    strong += 0.42;
                } else if slot.rem_euclid(2) == 0 {
                    strong += 0.30;
                }
            }
            let pn = phrase.len() as f64;
            let p_score = -2.1 * (err_sq / pn).sqrt() + (strong / pn) - 0.70 * (collisions as f64);
            if p_score > best_p_score {
                best_p_score = p_score;
                best_tuple = (err_sq, strong, collisions);
            }
        }
        total_err_sq += best_tuple.0;
        total_strong += best_tuple.1;
        total_collisions += best_tuple.2;
    }

    let n = raw_notes.len() as f64;
    let rmse = (total_err_sq / n).sqrt();
    let oct = (f64::from(bpm) / 112.0).log2();
    let prior = -0.20 * oct * oct;
    -2.1 * rmse + (total_strong / n) - 0.70 * (total_collisions as f64) + 0.45 * norm_hist + prior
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

    if raw_notes_in.iter().any(|n| {
        n.end_frame <= n.start_frame
            || n.end_frame > MAX_CLIP_FRAMES
            || n.midi_pitch > MAX_MIDI_PITCH
    }) {
        return Err(HumfolioError::new(
            ErrorCode::ClipRange,
            "invalid raw note bounds or pitch",
        ));
    }
    if opts.tap_frames.len() >= 4 && opts.tap_frames.windows(2).any(|w| w[1] <= w[0]) {
        return Err(HumfolioError::new(
            ErrorCode::InvalidBeatMap,
            "tap frames must increase",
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

    let frames_per_beat = (SAMPLE_RATE as f64) * 60.0 / f64::from(bpm);
    let grid_ticks: u64 = if opts.allow_sixteenth_grid { 120 } else { 240 };
    let frames_per_grid = frames_per_beat * (grid_ticks as f64) / (TICKS_PER_QUARTER as f64);

    // First note origin (keep pre-first-note silence out of leading whole-bar rests per 02 §7.3)
    let origin_frame = raw[0].start_frame;

    let corrected = if opts.override_bpm.is_none()
        && opts.tap_frames.len() < 4
        && opts.first_downbeat_frame.is_none()
    {
        lattice::drift_corrected(&raw, frames_per_grid)
    } else {
        None
    };
    let grid = corrected.as_deref().unwrap_or(&raw);
    let path = lattice::solve(grid, frames_per_grid, grid_ticks);
    let mut notes = Vec::with_capacity(raw.len());
    for (idx, (r, (actual_g, end))) in raw.iter().zip(path).enumerate() {
        let ideal_start_grid =
            (grid[idx].start_frame - grid[0].start_frame) as f64 / frames_per_grid;
        let onset_tick = actual_g * grid_ticks;
        let dur_tick = (end - actual_g) * grid_ticks;
        let mut doubts = r.doubt_reasons.clone();
        // Flag potential triplet approximation when timing residual > 32% of grid unit
        let timing_err = (actual_g as f64 - ideal_start_grid).abs();
        if timing_err > 0.32 {
            push_unique(&mut doubts, DoubtReason::TripletApproximation);
        }

        notes.push(ScoreNote {
            event_id: if r.event_id.is_empty() {
                format!("n{}", idx + 1)
            } else {
                r.event_id.clone()
            },
            pitch: r.midi_pitch,
            onset_tick,
            duration_tick: dur_tick,
            source_event_ids: vec![r.event_id.clone()],
            source_frame_range: Some((r.start_frame, r.end_frame)),
            spelling_override: None,
            confirmed_doubt: false,
            doubt_reasons: doubts,
        });
    }

    // Meter places bar lines on the same grid as the score. It never moves notes.
    let first_downbeat = opts.first_downbeat_frame.map(|frame| {
        let slots = frame.saturating_sub(origin_frame) as f64 / frames_per_grid;
        slots.round() as u64 * grid_ticks
    });
    let (meter, pickup_ticks) =
        meter_and_pickup(&notes, grid_ticks, opts.override_meter, first_downbeat);

    // Build BeatMap anchors and compute holdout-onset residual P95 (`02 §7.3`)
    let (beat_anchors, residual_p95_ms) = fit_vocal_anchors(&notes, meter, pickup_ticks, bpm);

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

/// Search both the time signature and the position of beat one. A pickup is
/// measured from the first attack, never from the start of the audio file.
fn meter_and_pickup(
    notes: &[ScoreNote],
    grid: u64,
    fixed_meter: Option<Meter>,
    fixed_downbeat: Option<u64>,
) -> (Meter, u64) {
    let fallback = fixed_meter.unwrap_or(Meter::FourFour);
    // Keep the opening short-to-long cue when there is no repeated pattern.
    // Explicit beat one (including the first attack itself) always wins.
    let pickup = fixed_downbeat.unwrap_or_else(|| match notes {
        [first, second, _, ..]
            if first.duration_tick <= TICKS_PER_QUARTER / 2
                && second.duration_tick >= 2 * first.duration_tick
                && (TICKS_PER_QUARTER / 2..=TICKS_PER_QUARTER).contains(&second.onset_tick) =>
        {
            second.onset_tick
        }
        _ => 0,
    });
    let mut best = (fallback, pickup % fallback.bar_ticks());
    // Ignore contrasts smaller than half the finest (sixteenth-note) grid step.
    let mut best_score = crate::POLICY.meter_contrast;
    // Automatic pickup detection only considers eighth-note (240-tick) or coarser boundaries;
    // odd sixteenth-note pickups are only honored when the user explicitly sets beat one.
    let phase_step = if fixed_downbeat.is_some() {
        grid as usize
    } else {
        (TICKS_PER_QUARTER / 2).max(grid) as usize
    };
    for meter in [Meter::FourFour, Meter::ThreeFour] {
        if fixed_meter.is_some_and(|m| m != meter) {
            continue;
        }
        let bar = meter.bar_ticks();
        for phase in (0..bar).step_by(phase_step) {
            if fixed_downbeat.is_some_and(|tick| tick % bar != phase) {
                continue;
            }
            let score =
                downbeat_contrast(notes, bar, phase) + phrase::boundary_contrast(notes, bar, phase);
            if score > best_score {
                best = (meter, phase);
                best_score = score;
            }
        }
    }
    best
}

#[derive(Default)]
struct Accents {
    hits: u64,
    sum: f64,
    longest: f64,
    shortest: f64,
}

impl Accents {
    fn add(&mut self, duration_ticks: u64) {
        // An attack counts even when short. Limit the influence of held notes.
        let accent = 0.5 + (duration_ticks as f64 / TICKS_PER_QUARTER as f64).min(2.0);
        if self.hits == 0 || accent < self.shortest {
            self.shortest = accent;
        }
        self.hits += 1;
        self.sum += accent;
        self.longest = self.longest.max(accent);
    }

    // Bounds on the mean with any one observation removed. The two groups
    // must still differ without e.g. one unusually long final note.
    fn mean_bounds(&self, positions: u64) -> (f64, f64) {
        let min = if self.hits < positions {
            0.0
        } else {
            self.shortest
        };
        let n = (positions - 1) as f64;
        ((self.sum - self.longest) / n, (self.sum - min) / n)
    }
}

/// Compare accents per bar to other beats on the same pulse. Counting the
/// available positions (including rests) avoids rewarding 3/4 for having
/// more bar lines, or rewarding a late pickup for skipping early weak notes.
fn downbeat_contrast(notes: &[ScoreNote], bar: u64, phase: u64) -> f64 {
    let beat = TICKS_PER_QUARTER;
    let subdivision = phase % beat;
    let last = notes.last().map_or(0, |n| n.onset_tick);
    if last < phase + bar {
        return 0.0;
    }
    let bars = (last - phase) / bar + 1;
    let peers = (last - subdivision) / beat + 1 - bars;
    let mut strong = Accents::default();
    let mut weak = Accents::default();
    for note in notes {
        if note.onset_tick % beat != subdivision {
            continue;
        }
        if note.onset_tick % bar == phase {
            strong.add(note.duration_tick);
        } else {
            weak.add(note.duration_tick);
        }
    }
    if strong.hits < 2 {
        return 0.0;
    }
    let (strong_min, strong_max) = strong.mean_bounds(bars);
    let (weak_min, weak_max) = weak.mean_bounds(peers);
    // A recurring short attack surrounded by longer notes can mark beat one
    // too. Give it less weight, and never interpret rests as short accents.
    if weak_min > strong_max && strong.hits == bars {
        0.7 * (weak_min - strong_max)
    } else {
        strong_min - weak_max
    }
}

/// Fit alternating acoustic onsets, retaining the others for independent QC.
/// A final release anchor preserves the last note, even with leading silence
/// or a ritardando. The instrumental remainder is relative to that release.
pub fn fit_vocal_anchors(
    notes: &[ScoreNote],
    meter: Meter,
    pickup_ticks: u64,
    bpm: u16,
) -> (Vec<BeatAnchor>, Option<f64>) {
    let observed = observed_onsets(notes);
    let mut anchors = Vec::new();
    let mut holdouts = Vec::new();
    for (idx, &point) in observed.iter().enumerate() {
        if idx % 2 == 0 || idx + 1 == observed.len() {
            anchors.push(point);
        } else {
            holdouts.push(point);
        }
    }
    let Some((end_tick, end_frame)) = notes
        .last()
        .and_then(|n| Some((n.end_tick()?, n.source_frame_range?.1)))
    else {
        return (anchors, None);
    };
    anchors = phrase::change_points(&anchors);
    anchors.push(BeatAnchor {
        tick: end_tick,
        frame: end_frame,
    });
    let bar = meter.bar_ticks();
    let padded_end = pickup_ticks.saturating_add(
        end_tick
            .saturating_sub(pickup_ticks)
            .div_ceil(bar)
            .max(1)
            .saturating_mul(bar),
    );
    if padded_end > end_tick {
        let Some(pad) = steady_tick_to_frame(padded_end - end_tick, bpm) else {
            return (anchors, None);
        };
        anchors.push(BeatAnchor {
            tick: padded_end,
            frame: end_frame.saturating_add(pad),
        });
    }
    let residual = if valid_anchors(&observed) && observed[0].tick == 0 {
        holdout_error_ms(&anchors, &holdouts)
    } else {
        None
    };
    (anchors, residual)
}

/// Taps are wall-clock bar downbeats. Only their differences describe the
/// recording. Preserve the original vocal offset and any pickup, and check
/// the tapped timeline against all vocal onsets except the origin used to fit it.
pub fn fit_tapped_anchors(
    melody: &Melody,
    taps_ms: &[u64],
) -> Result<(Vec<BeatAnchor>, Option<f64>)> {
    let invalid = || {
        HumfolioError::new(
            ErrorCode::InvalidBeatMap,
            "Tap consecutive downbeats in increasing time order within the recording.",
        )
    };
    if taps_ms.len() < 2 || taps_ms.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(invalid());
    }
    let observed = observed_onsets(melody.notes());
    if !valid_anchors(&observed) || observed[0].tick != 0 {
        return Err(HumfolioError::new(
            ErrorCode::InvalidBeatMap,
            "Missing or out-of-order vocal onsets. Use steady tempo.",
        ));
    }
    let to_frames = |ms: u64| {
        ms.checked_mul(SAMPLE_RATE / 1000)
            .filter(|&f| f <= MAX_MAP_FRAME)
            .ok_or_else(invalid)
    };
    let bar = melody.meter().bar_ticks();
    let pickup = melody.pickup_ticks();
    let mut anchors = Vec::with_capacity(taps_ms.len() + 1);
    let mut first_downbeat = observed[0].frame;
    if pickup > 0 {
        anchors.push(observed[0]);
        let first_bar_frames = to_frames(taps_ms[1] - taps_ms[0])?;
        first_downbeat += first_bar_frames.checked_mul(pickup).ok_or_else(invalid)? / bar;
    }
    for (idx, &ms) in taps_ms.iter().enumerate() {
        anchors.push(BeatAnchor {
            tick: pickup + idx as u64 * bar,
            frame: first_downbeat + to_frames(ms - taps_ms[0])?,
        });
    }
    if !valid_anchors(&anchors) {
        return Err(invalid());
    }
    let residual = if anchors.last().is_some_and(|a| a.tick >= melody.end_tick()) {
        holdout_error_ms(&anchors, &observed[1..])
    } else {
        None
    };
    Ok((anchors, residual))
}

fn observed_onsets(notes: &[ScoreNote]) -> Vec<BeatAnchor> {
    // A score split creates two ranges with the same source event. The split
    // point is inferred from score duration and cannot serve as acoustic evidence.
    let mut seen = std::collections::HashSet::new();
    notes
        .iter()
        .filter_map(|note| {
            let (frame, _) = note.source_frame_range?;
            if let Some(id) = note.source_event_ids.first().filter(|id| !id.is_empty()) {
                if !seen.insert(id) {
                    return None;
                }
            }
            Some(BeatAnchor {
                tick: note.onset_tick,
                frame,
            })
        })
        .collect()
}

fn holdout_error_ms(anchors: &[BeatAnchor], holdouts: &[BeatAnchor]) -> Option<f64> {
    // A single verification point cannot distinguish local drift from a
    // coincidental match. Never discard evidence outside the fitted domain.
    if holdouts.len() < 2 || !valid_anchors(anchors) {
        return None;
    }
    let provisional = BeatMap::new(
        String::new(),
        String::new(),
        String::new(),
        anchors.to_vec(),
        None,
        0,
    )
    .ok()?;
    let mut errors = Vec::with_capacity(holdouts.len());
    for point in holdouts {
        errors.push(point.frame.abs_diff(provisional.frame_at(point.tick)?));
    }
    errors.sort_unstable();
    let p95 = (errors.len() * 95).div_ceil(100) - 1;
    Some(errors[p95] as f64 * 1000.0 / SAMPLE_RATE as f64)
}

fn push_unique(v: &mut Vec<DoubtReason>, r: DoubtReason) {
    if !v.contains(&r) {
        v.push(r);
    }
}
