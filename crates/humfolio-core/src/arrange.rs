#![forbid(unsafe_code)]

//! Whole-phrase DP harmony search, `piano_ballad` / `light_pop` arrangement generation,
//! local bar re-arrangement with frozen exterior events, and deterministic seeding (`WP-09 / 02 §7.4`).

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    ArrangeDensity, Arrangement, ArrangementTrack, ChordQuality, ChordSlot, ChordSymbol, ErrorCode,
    HumfolioError, KeyMode, KeySignature, Melody, Meter, Result, Style, TrackEvent, TrackRole,
    TICKS_PER_QUARTER,
};

pub const TEMPLATE_VERSION: &str = "1.0.0";

/// Parameters controlling arrangement generation and local re-arrangement (`02 §8.4`).
#[derive(Clone, Debug)]
pub struct ArrangeParams<'a> {
    pub arrangement_id: String,
    pub style: Style,
    pub seed: u64,
    pub fixed_bars: Vec<u32>,
    pub target_bars: Vec<u32>,
    pub parent: Option<&'a Arrangement>,
    pub created_at: u64,
}

/// Estimate best major/minor `KeySignature` by weighted pitch-class duration (`02 §7.4`).
/// Never modifies MIDI pitches.
pub fn estimate_key_signature(melody: &Melody) -> KeySignature {
    let mut pc_weights = [0.0f64; 12];
    let bar_ticks = melody.meter().bar_ticks();
    let pickup = melody.pickup_ticks();
    let last_idx = melody.notes().len().saturating_sub(1);

    for (idx, n) in melody.notes().iter().enumerate() {
        let dur_beats = n.duration_tick as f64 / TICKS_PER_QUARTER as f64;
        let rel = n.onset_tick.saturating_sub(pickup);
        let strong_bonus = if rel.is_multiple_of(bar_ticks) {
            1.4
        } else {
            1.0
        };
        let cadence_bonus = if idx == last_idx { 2.0 } else { 1.0 };
        pc_weights[(n.pitch % 12) as usize] += dur_beats * strong_bonus * cadence_bonus;
    }

    const MAJOR_FIFTHS: [i8; 12] = [0, -5, 2, -3, 4, -1, 6, 1, -4, 3, -2, 5];
    const MINOR_FIFTHS: [i8; 12] = [-3, 4, -1, 6, 1, -4, 3, -2, 5, 0, -5, 2];

    let mut best_key = melody.key_sig();
    let mut best_score = f64::NEG_INFINITY;
    for tonic in 0..12u8 {
        for mode in [KeyMode::Major, KeyMode::Minor] {
            let fifths = match mode {
                KeyMode::Major => MAJOR_FIFTHS[tonic as usize],
                KeyMode::Minor => MINOR_FIFTHS[tonic as usize],
            };
            let ks = KeySignature::new(tonic, mode, fifths);
            let scale = ks.scale_pcs();
            let mut score = 0.0;
            for (pc, &w) in pc_weights.iter().enumerate() {
                let pc_u8 = pc as u8;
                if pc_u8 == tonic {
                    score += w * 1.6;
                } else if pc_u8 == (tonic + 7) % 12 {
                    score += w * 1.2;
                } else if scale.contains(&pc_u8) {
                    score += w * 1.0;
                } else {
                    score -= w * 0.9;
                }
            }
            if score > best_score {
                best_score = score;
                best_key = ks;
            }
        }
    }
    best_key
}

/// Generate a complete or locally re-arranged `Arrangement` from an immutable `Melody` (`I-01 / T-S01`).
pub fn generate_arrangement(melody: &Melody, params: &ArrangeParams<'_>) -> Result<Arrangement> {
    generate_arrangement_with_density(melody, params, ArrangeDensity::Balanced)
}

/// Generate an `Arrangement` with an explicit rhythmic texture density (`Sparse` / `Balanced` / `Full`).
pub fn generate_arrangement_with_density(
    melody: &Melody,
    params: &ArrangeParams<'_>,
    density: ArrangeDensity,
) -> Result<Arrangement> {
    // Hard I-01 invariant check upfront (caller can also double-verify after commit)
    melody.verify_unchanged(melody.notes())?;

    let bar_ticks = melody.meter().bar_ticks();
    let pickup = melody.pickup_ticks();
    let end_tick = melody.end_tick();
    let num_ordinary_bars = if end_tick <= pickup {
        1u32
    } else {
        ((end_tick - pickup).div_ceil(bar_ticks)).max(1) as u32
    };

    // Validate target/fixed bar ranges (`02 §8.4`: ordinary bars 1..=N, pickup = 0)
    for &b in params.fixed_bars.iter().chain(params.target_bars.iter()) {
        if b > num_ordinary_bars {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                format!("bar {b} exceeds arrangement range 0..={num_ordinary_bars}"),
            ));
        }
    }

    let fixed_set: BTreeSet<u32> = params.fixed_bars.iter().copied().collect();
    let target_set: BTreeSet<u32> = if params.target_bars.is_empty() {
        (1..=num_ordinary_bars).collect()
    } else {
        params.target_bars.iter().copied().collect()
    };

    // Detect contradiction: a bar cannot be simultaneously fixed and forced to re-harmonize if parent missing
    if let Some(parent) = params.parent {
        if parent.melody_id != melody.melody_id() {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "parentArrangementId does not belong to target melodyId",
            ));
        }
    }

    let key = estimate_key_signature(melody);
    let diatonic_candidates = build_candidate_chords(key);

    // Map existing parent chords by bar for fixed/frozen lookup
    let parent_chords: BTreeMap<u32, ChordSlot> = params
        .parent
        .map(|p| p.chords.iter().map(|c| (c.bar_index, c.clone())).collect())
        .unwrap_or_default();

    // Whole-phrase DP harmony search across bars 1..=num_ordinary_bars (`02 §7.4`)
    // best[t, c] = fit(t, c) + max_p(best[t-1, p] + transition(p, c))
    let n_bars = num_ordinary_bars as usize;
    let n_cands = diatonic_candidates.len();
    let mut dp = vec![vec![f64::NEG_INFINITY; n_cands]; n_bars];
    let mut back = vec![vec![0usize; n_cands]; n_bars];

    // Precompute allowed candidate set per bar (fixed or frozen exterior bar locks to parent chord)
    let mut bar_locked_chord: Vec<Option<ChordSymbol>> = vec![None; n_bars];
    for bar_1 in 1..=num_ordinary_bars {
        let is_locked = fixed_set.contains(&bar_1) || !target_set.contains(&bar_1);
        if is_locked {
            if let Some(slot) = parent_chords.get(&bar_1) {
                bar_locked_chord[(bar_1 - 1) as usize] = Some(slot.chord);
            }
        }
    }

    for t in 0..n_bars {
        let bar_1 = (t + 1) as u32;
        let bar_start = pickup + (t as u64) * bar_ticks;
        let bar_end = bar_start + bar_ticks;

        for (c_idx, &cand) in diatonic_candidates.iter().enumerate() {
            if let Some(locked) = bar_locked_chord[t] {
                if cand != locked {
                    continue;
                }
            }
            let fit = chord_melody_fit(
                melody,
                cand,
                bar_start,
                bar_end,
                t + 1 == n_bars,
                key,
                params.style,
                params.seed,
                bar_1,
            );
            if t == 0 {
                let prior = style_opening_prior(cand, key, params.style);
                dp[0][c_idx] = fit + prior;
            } else {
                let mut best_prev = f64::NEG_INFINITY;
                let mut best_p = 0usize;
                for (p_idx, &prev_c) in diatonic_candidates.iter().enumerate() {
                    if !dp[t - 1][p_idx].is_finite() {
                        continue;
                    }
                    let tr = chord_transition(prev_c, cand, key, params.style);
                    let sc = dp[t - 1][p_idx] + tr;
                    if sc > best_prev {
                        best_prev = sc;
                        best_p = p_idx;
                    }
                }
                if best_prev.is_finite() {
                    dp[t][c_idx] = fit + best_prev;
                    back[t][c_idx] = best_p;
                }
            }
        }
    }

    // Backtrack optimal chord sequence
    let last_c = (0..n_cands)
        .max_by(|&a, &b| dp[n_bars - 1][a].total_cmp(&dp[n_bars - 1][b]))
        .unwrap_or(0);
    let mut chosen_idx = vec![0usize; n_bars];
    chosen_idx[n_bars - 1] = last_c;
    for t in (1..n_bars).rev() {
        chosen_idx[t - 1] = back[t][chosen_idx[t]];
    }

    // Build ChordSlots preserving fixed & frozen bars and picking distinct runner-up alternatives
    let mut chords = Vec::with_capacity(n_bars);
    for t in 0..n_bars {
        let bar_1 = (t + 1) as u32;
        let bar_start = pickup + (t as u64) * bar_ticks;
        let is_fixed = fixed_set.contains(&bar_1);
        let is_frozen = !target_set.contains(&bar_1);

        if (is_fixed || is_frozen) && parent_chords.contains_key(&bar_1) {
            let mut slot = parent_chords[&bar_1].clone();
            slot.fixed = is_fixed || slot.fixed;
            chords.push(slot);
            continue;
        }

        let chosen = diatonic_candidates[chosen_idx[t]];
        // Pick distinct runner-up (different root or quality, not just inversion)
        let alt = (0..n_cands)
            .filter(|&i| diatonic_candidates[i].root_pc != chosen.root_pc && dp[t][i].is_finite())
            .max_by(|&a, &b| dp[t][a].total_cmp(&dp[t][b]))
            .map(|i| diatonic_candidates[i]);

        chords.push(ChordSlot {
            bar_index: bar_1,
            onset_tick: bar_start,
            duration_tick: bar_ticks,
            chord: chosen,
            alternative: alt,
            fixed: is_fixed,
        });
    }

    // Generate tracks per style, freezing ALL events outside `target_bars` if parent has matching style (`T-S01`)
    let can_freeze_parent_tracks = params
        .parent
        .is_some_and(|p| p.style == params.style && !params.target_bars.is_empty());

    let tracks = match params.style {
        Style::PianoBallad => vec![build_track_with_local_freeze(
            melody,
            &chords,
            TrackRole::Piano,
            "Piano",
            "trk_piano",
            params,
            density,
            &target_set,
            can_freeze_parent_tracks,
        )],
        Style::LightPop => vec![
            build_track_with_local_freeze(
                melody,
                &chords,
                TrackRole::Keyboard,
                "Keyboard",
                "trk_keyboard",
                params,
                density,
                &target_set,
                can_freeze_parent_tracks,
            ),
            build_track_with_local_freeze(
                melody,
                &chords,
                TrackRole::Bass,
                "Bass",
                "trk_bass",
                params,
                density,
                &target_set,
                can_freeze_parent_tracks,
            ),
            build_track_with_local_freeze(
                melody,
                &chords,
                TrackRole::Drums,
                "Drums",
                "trk_drums",
                params,
                density,
                &target_set,
                can_freeze_parent_tracks,
            ),
        ],
        Style::AcousticGuitar => vec![
            build_track_with_local_freeze(
                melody,
                &chords,
                TrackRole::Guitar,
                "Acoustic Guitar",
                "trk_guitar",
                params,
                density,
                &target_set,
                can_freeze_parent_tracks,
            ),
            build_track_with_local_freeze(
                melody,
                &chords,
                TrackRole::Bass,
                "Bass",
                "trk_bass",
                params,
                density,
                &target_set,
                can_freeze_parent_tracks,
            ),
            build_track_with_local_freeze(
                melody,
                &chords,
                TrackRole::Strings,
                "Strings Pad",
                "trk_strings",
                params,
                density,
                &target_set,
                can_freeze_parent_tracks,
            ),
        ],
        Style::WarmStrings => vec![
            build_track_with_local_freeze(
                melody,
                &chords,
                TrackRole::Piano,
                "Piano",
                "trk_piano",
                params,
                density,
                &target_set,
                can_freeze_parent_tracks,
            ),
            build_track_with_local_freeze(
                melody,
                &chords,
                TrackRole::Strings,
                "Strings Ensemble",
                "trk_strings",
                params,
                density,
                &target_set,
                can_freeze_parent_tracks,
            ),
            build_track_with_local_freeze(
                melody,
                &chords,
                TrackRole::Bass,
                "Bass",
                "trk_bass",
                params,
                density,
                &target_set,
                can_freeze_parent_tracks,
            ),
        ],
    };

    Ok(Arrangement {
        arrangement_id: params.arrangement_id.clone(),
        project_id: melody.project_id().to_string(),
        melody_id: melody.melody_id().to_string(),
        parent_arrangement_id: params.parent.map(|p| p.arrangement_id.clone()),
        style: params.style,
        density,
        lead_timbre: params.parent.map(|p| p.lead_timbre).unwrap_or_default(),
        seed: params.seed,
        template_version: TEMPLATE_VERSION.to_string(),
        chords,
        fixed_bars: fixed_set.into_iter().collect(),
        tracks,
        favorited: false,
        created_at: params.created_at,
    })
}

/// Swap `bar_index`'s chord with its precomputed runner-up `alternative` and regenerate ONLY
/// that bar's backing track events, preserving all exterior bars verbatim (`01 R08 / I-01 / T-S01`).
pub fn swap_bar_chord_with_alternative(
    melody: &Melody,
    parent: &Arrangement,
    bar_index: u32,
    new_arrangement_id: String,
    created_at: u64,
) -> Result<Arrangement> {
    melody.verify_unchanged(melody.notes())?;
    if parent.melody_id != melody.melody_id() {
        return Err(HumfolioError::new(
            ErrorCode::InvalidTransition,
            "parent arrangement does not belong to target melody",
        ));
    }
    let Some(slot_pos) = parent.chords.iter().position(|c| c.bar_index == bar_index) else {
        return Err(HumfolioError::new(
            ErrorCode::InvalidTransition,
            format!("bar {bar_index} not found in arrangement"),
        ));
    };
    let current_slot = &parent.chords[slot_pos];
    if current_slot.fixed {
        return Err(HumfolioError::new(
            ErrorCode::InvalidTransition,
            format!("bar {bar_index} is pinned; unpin before switching chord"),
        ));
    }
    let Some(alt_chord) = current_slot.alternative else {
        return Err(HumfolioError::new(
            ErrorCode::InvalidTransition,
            format!("bar {bar_index} has no alternative chord"),
        ));
    };

    let mut new_chords = parent.chords.clone();
    let old_chord = new_chords[slot_pos].chord;
    new_chords[slot_pos].chord = alt_chord;
    new_chords[slot_pos].alternative = Some(old_chord);

    let target_set: BTreeSet<u32> = BTreeSet::from([bar_index]);
    let params = ArrangeParams {
        arrangement_id: new_arrangement_id.clone(),
        style: parent.style,
        seed: parent.seed.wrapping_add(1),
        fixed_bars: parent.fixed_bars.clone(),
        target_bars: vec![bar_index],
        parent: Some(parent),
        created_at,
    };

    let tracks = parent
        .tracks
        .iter()
        .map(|track| {
            build_track_with_local_freeze(
                melody,
                &new_chords,
                track.role,
                &track.name,
                &track.track_id,
                &params,
                parent.density,
                &target_set,
                true,
            )
        })
        .collect();

    Ok(Arrangement {
        arrangement_id: new_arrangement_id,
        project_id: melody.project_id().to_string(),
        melody_id: melody.melody_id().to_string(),
        parent_arrangement_id: Some(parent.arrangement_id.clone()),
        style: parent.style,
        density: parent.density,
        lead_timbre: parent.lead_timbre,
        seed: params.seed,
        template_version: TEMPLATE_VERSION.to_string(),
        chords: new_chords,
        fixed_bars: parent.fixed_bars.clone(),
        tracks,
        favorited: false,
        created_at,
    })
}

#[expect(
    clippy::too_many_arguments,
    clippy::fn_params_excessive_bools,
    reason = "the internal track builder threads the arrangement inputs explicitly"
)]
fn build_track_with_local_freeze(
    melody: &Melody,
    chords: &[ChordSlot],
    role: TrackRole,
    name: &str,
    track_id: &str,
    params: &ArrangeParams<'_>,
    density: ArrangeDensity,
    target_set: &BTreeSet<u32>,
    freeze_parent: bool,
) -> ArrangementTrack {
    let parent_track = if freeze_parent {
        params
            .parent
            .and_then(|p| p.tracks.iter().find(|t| t.role == role))
    } else {
        None
    };

    let mut events = Vec::new();
    let total_bars = chords.len() as u32;

    for slot in chords {
        let bar = slot.bar_index;
        // Freeze exterior bars verbatim from parent (`01 R08 / 02 §7.4 / T-S01`)
        if !target_set.contains(&bar) {
            if let Some(pt) = parent_track {
                events.extend(pt.events.iter().filter(|e| e.bar_index == bar).cloned());
                continue;
            }
        }
        // Deterministic PRNG seeded by `(projectId, phraseIdx, trackId, seed)` (`02 §7.4`)
        let phrase_idx = (bar - 1) / 4;
        let bar_seed = derive_seed(melody.project_id(), phrase_idx, track_id, params.seed, bar);
        let is_phrase_end = bar.is_multiple_of(4) || bar == total_bars;
        let next_chord = chords.get(bar as usize).map(|s| s.chord);

        let bar_events = match role {
            TrackRole::Piano => {
                render_piano_ballad_bar(slot, melody.meter(), is_phrase_end, density, bar_seed)
            }
            TrackRole::Keyboard => {
                render_pop_keyboard_bar(slot, melody.meter(), is_phrase_end, density, bar_seed)
            }
            TrackRole::Guitar => {
                render_acoustic_guitar_bar(slot, melody.meter(), is_phrase_end, density, bar_seed)
            }
            TrackRole::Strings => render_strings_pad_bar(slot, melody.meter(), density, bar_seed),
            TrackRole::Bass => {
                render_pop_bass_bar(slot, next_chord, melody.meter(), density, bar_seed)
            }
            TrackRole::Drums => {
                render_pop_drums_bar(slot, melody.meter(), is_phrase_end, density, bar_seed)
            }
            TrackRole::MelodyGuide => Vec::new(),
        };
        events.extend(bar_events);
    }

    events.sort_by_key(|e| (e.onset_tick, e.pitch));
    ArrangementTrack {
        track_id: track_id.to_string(),
        name: name.to_string(),
        role,
        gain_db: parent_track.map_or(
            match role {
                TrackRole::Drums => -3.0,
                TrackRole::Bass => -2.0,
                TrackRole::Strings => -4.5,
                TrackRole::Guitar => -2.0,
                _ => -1.5,
            },
            |pt| pt.gain_db,
        ),
        muted: parent_track.is_some_and(|pt| pt.muted),
        events,
    }
}

/// Piano ballad: left-hand bass anchoring strong beats, right-hand close-position arpeggio,
/// sparser at phrase ends, leaving pickup bar 0 silent (`01 R08 / 02 §7.4`).
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "the bar renderer takes the phrase-end flag used by the arrangement contract"
)]
fn render_piano_ballad_bar(
    slot: &ChordSlot,
    meter: Meter,
    is_phrase_end: bool,
    density: ArrangeDensity,
    seed: u64,
) -> Vec<TrackEvent> {
    let mut ev = Vec::new();
    let root_bass = 36 + slot.chord.root_pc; // C2..B2
    let pcs = slot.chord.pitch_classes();
    let voicing: Vec<u8> = pcs
        .iter()
        .enumerate()
        .map(|(i, &pc)| {
            let base = 48 + pc;
            if i > 0 && base < 52 {
                base + 12
            } else {
                base
            }
        })
        .collect();

    let bar_ticks = meter.bar_ticks();
    let vel_jitter = ((seed % 7) as i16) - 3;
    let vel = |base: i16| (base + vel_jitter).clamp(42, 108) as u8;

    // Left-hand root anchor on downbeat (plus fifth in Full density)
    ev.push(TrackEvent {
        bar_index: slot.bar_index,
        pitch: root_bass,
        onset_tick: slot.onset_tick,
        duration_tick: bar_ticks.min(960),
        velocity: vel(74),
    });
    if density == ArrangeDensity::Full {
        ev.push(TrackEvent {
            bar_index: slot.bar_index,
            pitch: root_bass + 7,
            onset_tick: slot.onset_tick + 960.min(bar_ticks / 2),
            duration_tick: bar_ticks / 2,
            velocity: vel(62),
        });
    }

    if is_phrase_end || density == ArrangeDensity::Sparse {
        // Gentle rolled triad at phrase ends or sparse mode
        for (i, &p) in voicing.iter().take(3).enumerate() {
            let offset = (i as u64) * 120;
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: p,
                onset_tick: slot.onset_tick + offset,
                duration_tick: bar_ticks.saturating_sub(offset).min(1440),
                velocity: vel(64),
            });
        }
        return ev;
    }

    // Alternate arpeggio pattern slightly by seed so re-rolling creates audible variation
    let steps: &[usize] = match (meter, seed % 2) {
        (Meter::FourFour, 0) => &[0, 1, 2, 1, 0, 2, 1, 2],
        (Meter::FourFour, _) => &[0, 2, 1, 2, 0, 1, 2, 1],
        (Meter::ThreeFour, 0) => &[0, 1, 2, 1, 2, 1],
        (Meter::ThreeFour, _) => &[0, 2, 1, 0, 2, 1],
    };
    let step_dur = 240u64;
    for (idx, &vi) in steps.iter().enumerate() {
        let p = voicing[vi % voicing.len()];
        let onset = slot.onset_tick + (idx as u64) * step_dur;
        if onset + step_dur <= slot.onset_tick + bar_ticks {
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: p,
                onset_tick: onset,
                duration_tick: if density == ArrangeDensity::Full {
                    step_dur * 2
                } else {
                    step_dur
                }
                .min(bar_ticks - (idx as u64) * step_dur),
                velocity: vel(if idx == 0 { 72 } else { 58 }),
            });
        }
    }
    ev
}

/// Acoustic guitar: warm fingerpicked arpeggio in 3/4 & 4/4, gentle strum on phrase endings.
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "the bar renderer takes the phrase-end flag used by the arrangement contract"
)]
fn render_acoustic_guitar_bar(
    slot: &ChordSlot,
    meter: Meter,
    is_phrase_end: bool,
    density: ArrangeDensity,
    seed: u64,
) -> Vec<TrackEvent> {
    let mut ev = Vec::new();
    let bar_ticks = meter.bar_ticks();
    let root = 40 + (slot.chord.root_pc % 12); // E2..D#3 guitar bass range
    let pcs = slot.chord.pitch_classes();
    let strings: Vec<u8> = [root]
        .into_iter()
        .chain(pcs.iter().map(|&pc| 52 + ((pc + 8) % 12)))
        .collect();
    let vel_j = ((seed % 7) as i16) - 3;
    let vel = |base: i16| (base + vel_j).clamp(44, 108) as u8;

    if is_phrase_end {
        for (i, &p) in strings.iter().take(4).enumerate() {
            let off = (i as u64) * 45;
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: p,
                onset_tick: slot.onset_tick + off,
                duration_tick: bar_ticks.saturating_sub(off).min(1440),
                velocity: vel(68),
            });
        }
        return ev;
    }

    let pattern: &[usize] = match (meter, density, seed % 2) {
        (Meter::FourFour, ArrangeDensity::Sparse, _) => &[0, 2, 1, 3],
        (Meter::FourFour, _, 0) => &[0, 2, 3, 2, 1, 2, 3, 2],
        (Meter::FourFour, _, _) => &[0, 1, 2, 3, 2, 1, 2, 3],
        (Meter::ThreeFour, ArrangeDensity::Sparse, _) => &[0, 2, 1],
        (Meter::ThreeFour, _, _) => &[0, 2, 3, 1, 3, 2],
    };
    let step_dur = if density == ArrangeDensity::Sparse {
        480u64
    } else {
        240u64
    };
    for (idx, &si) in pattern.iter().enumerate() {
        let off = (idx as u64) * step_dur;
        if off >= bar_ticks {
            break;
        }
        let p = strings[si % strings.len()];
        ev.push(TrackEvent {
            bar_index: slot.bar_index,
            pitch: p,
            onset_tick: slot.onset_tick + off,
            duration_tick: (step_dur * 2).min(bar_ticks - off),
            velocity: vel(if idx == 0 { 76 } else { 62 }),
        });
    }
    if density == ArrangeDensity::Full && meter == Meter::FourFour {
        // Gentle strum accent on beat 3
        for (i, &p) in strings.iter().skip(1).take(3).enumerate() {
            let off = 960 + (i as u64) * 30;
            if off < bar_ticks {
                ev.push(TrackEvent {
                    bar_index: slot.bar_index,
                    pitch: p,
                    onset_tick: slot.onset_tick + off,
                    duration_tick: 480.min(bar_ticks - off),
                    velocity: vel(56),
                });
            }
        }
    }
    ev
}

/// Sustained strings ensemble pad voicing keeping out of high vocal register.
fn render_strings_pad_bar(
    slot: &ChordSlot,
    meter: Meter,
    density: ArrangeDensity,
    seed: u64,
) -> Vec<TrackEvent> {
    let mut ev = Vec::new();
    let bar_ticks = meter.bar_ticks();
    let vel_j = ((seed % 5) as i16) - 2;
    let base_vel = match density {
        ArrangeDensity::Sparse => 46,
        ArrangeDensity::Balanced => 56,
        ArrangeDensity::Full => 64,
    };
    let pcs = slot.chord.pitch_classes();
    let voices = match density {
        ArrangeDensity::Sparse => 2,
        ArrangeDensity::Balanced => 3,
        ArrangeDensity::Full => pcs.len().min(4),
    };
    for &pc in pcs.iter().take(voices) {
        let pitch = 55 + ((pc + 5) % 12); // G3..F#4 warm mid register
        ev.push(TrackEvent {
            bar_index: slot.bar_index,
            pitch,
            onset_tick: slot.onset_tick,
            duration_tick: bar_ticks,
            velocity: (base_vel + vel_j).clamp(36, 90) as u8,
        });
    }
    if density == ArrangeDensity::Full {
        if let Some(&root_pc) = pcs.first() {
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: 48 + root_pc,
                onset_tick: slot.onset_tick,
                duration_tick: bar_ticks,
                velocity: (base_vel - 6 + vel_j).clamp(34, 84) as u8,
            });
        }
    }
    ev
}

/// Light pop keyboard: syncopated chord stabs with breathing space (`02 §7.4`).
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "the bar renderer takes the phrase-end flag used by the arrangement contract"
)]
fn render_pop_keyboard_bar(
    slot: &ChordSlot,
    meter: Meter,
    is_phrase_end: bool,
    density: ArrangeDensity,
    seed: u64,
) -> Vec<TrackEvent> {
    let mut ev = Vec::new();
    let voicing: Vec<u8> = slot
        .chord
        .pitch_classes()
        .into_iter()
        .map(|pc| 54 + ((pc + 6) % 12)) // mid-register avoiding high vocal clash
        .collect();
    let vel_j = ((seed % 7) as i16) - 3;
    let hits: &[(u64, u64)] = match (meter, is_phrase_end, density) {
        (Meter::FourFour, true, _) => &[(0, 960)],
        (Meter::FourFour, false, ArrangeDensity::Sparse) => &[(0, 720), (960, 480)],
        (Meter::FourFour, false, ArrangeDensity::Full) => {
            &[(0, 360), (480, 240), (720, 240), (1200, 360), (1680, 240)]
        }
        (Meter::FourFour, false, ArrangeDensity::Balanced) => &[(0, 360), (720, 240), (1200, 480)],
        (Meter::ThreeFour, true, _) => &[(0, 720)],
        (Meter::ThreeFour, false, ArrangeDensity::Sparse) => &[(0, 960)],
        (Meter::ThreeFour, false, ArrangeDensity::Full) => &[(0, 360), (480, 360), (960, 360)],
        (Meter::ThreeFour, false, ArrangeDensity::Balanced) => &[(0, 360), (720, 480)],
    };
    for &(off, dur) in hits {
        for &p in &voicing {
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: p,
                onset_tick: slot.onset_tick + off,
                duration_tick: dur,
                velocity: (72 + vel_j).clamp(48, 105) as u8,
            });
        }
    }
    ev
}

/// Light pop bass: root-priority groove with phrase transition walk-up (`02 §7.4`).
fn render_pop_bass_bar(
    slot: &ChordSlot,
    next_chord: Option<ChordSymbol>,
    meter: Meter,
    density: ArrangeDensity,
    seed: u64,
) -> Vec<TrackEvent> {
    let mut ev = Vec::new();
    let root = 36 + slot.chord.root_pc;
    let fifth = 36 + ((slot.chord.root_pc + 7) % 12);
    let vel_j = ((seed % 5) as i16) - 2;
    let v = (80 + vel_j).clamp(55, 105) as u8;

    match meter {
        Meter::FourFour if density == ArrangeDensity::Sparse => {
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: root,
                onset_tick: slot.onset_tick,
                duration_tick: 1440,
                velocity: v,
            });
        }
        Meter::FourFour => {
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: root,
                onset_tick: slot.onset_tick,
                duration_tick: 720,
                velocity: v,
            });
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: fifth,
                onset_tick: slot.onset_tick + 720,
                duration_tick: 480,
                velocity: v.saturating_sub(6),
            });
            if density == ArrangeDensity::Full {
                ev.push(TrackEvent {
                    bar_index: slot.bar_index,
                    pitch: root + 12,
                    onset_tick: slot.onset_tick + 1200,
                    duration_tick: 240,
                    velocity: v.saturating_sub(10),
                });
            }
            let lead = next_chord
                .map(|nc| 36 + ((nc.root_pc + 11) % 12))
                .unwrap_or(root);
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: lead,
                onset_tick: slot.onset_tick + 1440,
                duration_tick: 480,
                velocity: v.saturating_sub(4),
            });
        }
        Meter::ThreeFour => {
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: root,
                onset_tick: slot.onset_tick,
                duration_tick: 480,
                velocity: v,
            });
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: fifth,
                onset_tick: slot.onset_tick + 480,
                duration_tick: 480,
                velocity: v.saturating_sub(8),
            });
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: root,
                onset_tick: slot.onset_tick + 960,
                duration_tick: 480,
                velocity: v.saturating_sub(4),
            });
        }
    }
    ev
}

/// Light pop drums: separate 3/4 and 4/4 patterns; short fill strictly ends BEFORE next phrase downbeat (`01 R08`).
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "the bar renderer takes the phrase-end flag used by the arrangement contract"
)]
fn render_pop_drums_bar(
    slot: &ChordSlot,
    meter: Meter,
    is_phrase_end: bool,
    density: ArrangeDensity,
    seed: u64,
) -> Vec<TrackEvent> {
    const KICK: u8 = 36;
    const SNARE: u8 = 38;
    const CLOSED_HH: u8 = 42;
    const TOM_MID: u8 = 47;

    let mut ev = Vec::new();
    let bar_ticks = meter.bar_ticks();
    let vel_j = ((seed % 5) as i16) - 2;
    let push = |ev: &mut Vec<TrackEvent>, pitch: u8, off: u64, dur: u64, base_v: i16| {
        if off + dur <= bar_ticks {
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch,
                onset_tick: slot.onset_tick + off,
                duration_tick: dur,
                velocity: (base_v + vel_j).clamp(40, 110) as u8,
            });
        }
    };

    match meter {
        Meter::FourFour => {
            let hh_step = if density == ArrangeDensity::Sparse {
                480u64
            } else {
                240u64
            };
            let hh_count = bar_ticks / hh_step;
            for step in 0..hh_count {
                push(
                    &mut ev,
                    CLOSED_HH,
                    step * hh_step,
                    120,
                    if step.is_multiple_of(2) { 68 } else { 52 },
                );
            }
            push(&mut ev, KICK, 0, 180, 92);
            push(&mut ev, SNARE, 480, 180, 82);
            push(&mut ev, KICK, 960, 180, 86);
            if density == ArrangeDensity::Full {
                push(&mut ev, KICK, 1200, 150, 74);
            }
            push(&mut ev, SNARE, 1440, 180, 84);
            if is_phrase_end {
                // Short fill strictly ending at bar_ticks (1920), never crossing next downbeat
                push(&mut ev, TOM_MID, 1680, 120, 78);
                push(&mut ev, SNARE, 1800, 120, 86);
            }
        }
        Meter::ThreeFour => {
            for step in 0..6u64 {
                push(
                    &mut ev,
                    CLOSED_HH,
                    step * 240,
                    120,
                    if step.is_multiple_of(2) { 64 } else { 48 },
                );
            }
            push(&mut ev, KICK, 0, 180, 90);
            push(&mut ev, SNARE, 480, 180, 74);
            push(&mut ev, SNARE, 960, 180, 70);
            if is_phrase_end {
                // Short fill ending strictly at 1440
                push(&mut ev, TOM_MID, 1200, 120, 76);
                push(&mut ev, SNARE, 1320, 120, 82);
            }
        }
    }
    ev
}

fn build_candidate_chords(key: KeySignature) -> Vec<ChordSymbol> {
    let scale = key.scale_pcs();
    let qualities: &[ChordQuality] = match key.mode {
        KeyMode::Major => &[
            ChordQuality::Major,
            ChordQuality::Minor,
            ChordQuality::Minor,
            ChordQuality::Major,
            ChordQuality::Major,
            ChordQuality::Minor,
            ChordQuality::Diminished,
        ],
        KeyMode::Minor => &[
            ChordQuality::Minor,
            ChordQuality::Diminished,
            ChordQuality::Major,
            ChordQuality::Minor,
            ChordQuality::Minor,
            ChordQuality::Major,
            ChordQuality::Major,
        ],
    };
    let mut out = Vec::with_capacity(11);
    for (&pc, &q) in scale.iter().zip(qualities.iter()) {
        out.push(ChordSymbol::new(pc, q));
    }
    // Common seventh chords (V7, ii7, IVmaj7, Imaj7)
    out.push(ChordSymbol::new(scale[4], ChordQuality::Dominant7));
    out.push(ChordSymbol::new(scale[1], ChordQuality::Minor7));
    out.push(ChordSymbol::new(scale[0], ChordQuality::Major7));
    out.push(ChordSymbol::new(scale[3], ChordQuality::Major7));
    out
}

#[expect(
    clippy::too_many_arguments,
    clippy::fn_params_excessive_bools,
    reason = "the fit score needs independent bar, key, style, and seed inputs"
)]
fn chord_melody_fit(
    melody: &Melody,
    chord: ChordSymbol,
    bar_start: u64,
    bar_end: u64,
    is_final_bar: bool,
    key: KeySignature,
    _style: Style,
    seed: u64,
    bar_index: u32,
) -> f64 {
    let chord_pcs = chord.pitch_classes();
    let mut strong_fit = 0.0;
    let mut long_fit = 0.0;
    let mut clash = 0.0;

    for n in melody.notes() {
        let n_end = n.onset_tick + n.duration_tick;
        let overlap_start = n.onset_tick.max(bar_start);
        let overlap_end = n_end.min(bar_end);
        if overlap_end <= overlap_start {
            continue;
        }
        let dur_beats = (overlap_end - overlap_start) as f64 / TICKS_PER_QUARTER as f64;
        let pc = n.pitch % 12;
        let is_strong = (overlap_start - bar_start).is_multiple_of(TICKS_PER_QUARTER);
        if chord_pcs.contains(&pc) {
            if is_strong {
                strong_fit += 1.6 * dur_beats;
            }
            long_fit += dur_beats;
        } else {
            // Heavy clash penalty for semitone rub on strong/long notes; light weight on brief passing tones
            let has_semitone_rub = chord_pcs
                .iter()
                .any(|&c| (pc + 12 - c) % 12 == 1 || (c + 12 - pc) % 12 == 1);
            let penalty_mult = if is_strong && dur_beats >= 0.5 {
                if has_semitone_rub {
                    2.4
                } else {
                    1.2
                }
            } else {
                0.25
            };
            clash += penalty_mult * dur_beats;
        }
    }

    let cadence_fit = if is_final_bar && chord.root_pc == key.tonic_pc {
        2.5
    } else {
        0.0
    };
    // Subtle deterministic tie-break from seed so re-rolling with new seed explores musical alternatives
    let tie = (derive_seed(
        melody.project_id(),
        bar_index,
        "chord",
        seed,
        chord.root_pc as u32,
    ) % 100) as f64
        * 0.0005;

    strong_fit + long_fit + cadence_fit - clash + tie
}

fn style_opening_prior(chord: ChordSymbol, key: KeySignature, style: Style) -> f64 {
    let rel = (chord.root_pc + 12 - key.tonic_pc) % 12;
    match (style, rel) {
        (_, 0) => 1.5, // Tonic opening
        (Style::LightPop | Style::AcousticGuitar, 9) => 0.8,
        (Style::PianoBallad | Style::WarmStrings, 5) => 0.6,
        _ => 0.0,
    }
}

fn chord_transition(prev: ChordSymbol, next: ChordSymbol, key: KeySignature, style: Style) -> f64 {
    let interval = (next.root_pc + 12 - prev.root_pc) % 12;
    let bass_leap_cost = match interval {
        0 => 0.25,    // static harmony slight penalty to encourage motion
        5 | 7 => 0.0, // circle-of-fifths motion strongly favored
        2 | 10 | 3 | 9 => 0.2,
        _ => 0.8,
    };
    let frequent_change_cost = if prev == next { 0.0 } else { 0.15 };
    let v_to_i_bonus = if prev.root_pc == (key.tonic_pc + 7) % 12 && next.root_pc == key.tonic_pc {
        1.1
    } else {
        0.0
    };
    let style_prior = match style {
        Style::PianoBallad => 0.2,
        Style::LightPop => 0.25,
        Style::AcousticGuitar => 0.22,
        Style::WarmStrings => 0.18,
    };
    style_prior + v_to_i_bonus - bass_leap_cost - frequent_change_cost
}

fn derive_seed(project_id: &str, phrase_idx: u32, track_id: &str, seed: u64, extra: u32) -> u64 {
    // Deterministic SplitMix64 hash over `(projectId, phraseIdx, trackId, seed, extra)`
    let mut h = seed ^ 0x9e37_79b9_7f4a_7c15;
    for b in project_id.as_bytes().iter().chain(track_id.as_bytes()) {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        h ^= h >> 27;
    }
    h ^= (u64::from(phrase_idx) << 32) | u64::from(extra);
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}
