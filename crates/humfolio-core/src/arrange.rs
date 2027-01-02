#![forbid(unsafe_code)]

//! Whole-phrase DP harmony search, customizable multi-instrument arrangement generation,
//! variation-aware harmony exploration, local bar re-arrangement with frozen exterior events,
//! single-bar chord editing, and deterministic seeding (`WP-09 / 02 §7.4`).

mod review;
use std::collections::BTreeSet;

use crate::arrange_patterns::{
    render_role_bar, BarRenderCtx, BassPresence, MelodyActivity, MelodyShape, PhrasePos,
};
use crate::{
    default_instrumentation_for_style, ArrangeDensity, Arrangement, ArrangementTrack,
    BackingTrackSpec, ChordQuality, ChordSlot, ChordSymbol, ErrorCode, HarmonyFlavor,
    HumfolioError, KeyMode, KeySignature, Melody, Result, ScoreNote, Style, TrackRole, TrackTimbre,
    TICKS_PER_QUARTER,
};

pub const TEMPLATE_VERSION: &str = "1.5.0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FreezeMode {
    FreezeExterior,
    RenderAll,
}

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

/// Extended creative controls: rhythmic density, harmony color, and free backing instrumentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArrangeOptions {
    pub density: ArrangeDensity,
    pub harmony_flavor: HarmonyFlavor,
    /// Explicit backing track specs (`None` => default curated band for `params.style`).
    pub instrumentation: Option<Vec<BackingTrackSpec>>,
}

impl Default for ArrangeOptions {
    fn default() -> Self {
        Self {
            density: ArrangeDensity::Balanced,
            harmony_flavor: HarmonyFlavor::PopColor,
            instrumentation: None,
        }
    }
}

/// Estimate best major/minor `KeySignature` by weighted pitch-class duration (`02 §7.4`).
/// Never modifies MIDI pitches.
pub fn estimate_key_signature(melody: &Melody) -> KeySignature {
    let mut pc_weights = [0.0f64; 12];
    let bar_ticks = melody.meter().bar_ticks();
    let pickup = melody.pickup_ticks();
    let last_idx = melody.notes().len().saturating_sub(1);

    for (idx, n) in melody.notes().iter().enumerate() {
        let dur_beats = (n.duration_tick as f64 / TICKS_PER_QUARTER as f64).min(2.0);
        let rel = n.onset_tick.saturating_sub(pickup);
        let strong_bonus = if rel.is_multiple_of(bar_ticks) {
            1.3
        } else {
            1.0
        };
        let cadence_bonus = if idx == last_idx { 1.35 } else { 1.0 };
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
                let triad_intervals: [u8; 3] = match mode {
                    KeyMode::Major => [0, 4, 7],
                    KeyMode::Minor => [0, 3, 7],
                };
                let rel_pc = (pc_u8 + 12 - tonic) % 12;
                if pc_u8 == tonic {
                    score += w * 1.6;
                } else if pc_u8 == (tonic + 7) % 12 {
                    score += w * 1.2;
                } else if scale.contains(&pc_u8) {
                    score += w * 1.0;
                    if triad_intervals.contains(&rel_pc) {
                        score += w * 0.3;
                    }
                } else if mode == KeyMode::Minor && pc_u8 == (tonic + 11) % 12 {
                    score += w * 0.25;
                } else if mode == KeyMode::Minor && pc_u8 == (tonic + 9) % 12 {
                    score += w * 0.15;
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

/// Curated palette of musical chords in the melody's estimated key (for direct user chord picking).
pub fn diatonic_chord_palette(melody: &Melody, flavor: HarmonyFlavor) -> Vec<ChordSymbol> {
    let key = estimate_key_signature(melody);
    let mut palette = build_candidate_chords(key, ArrangeDensity::Full, flavor);
    // Ensure clean 7ths, add9 & sus color chords are offered even in Triads mode
    if flavor == HarmonyFlavor::Triads {
        for extra in build_candidate_chords(key, ArrangeDensity::Full, HarmonyFlavor::PopColor) {
            if !palette.contains(&extra) {
                palette.push(extra);
            }
        }
    }
    palette.truncate(22);
    palette
}

/// Generate a complete or locally re-arranged `Arrangement` from an immutable `Melody` (`I-01 / T-S01`).
pub fn generate_arrangement(melody: &Melody, params: &ArrangeParams<'_>) -> Result<Arrangement> {
    generate_arrangement_with_options(melody, params, &ArrangeOptions::default())
}

/// Generate an `Arrangement` with an explicit rhythmic texture density (`Sparse` / `Balanced` / `Full`).
pub fn generate_arrangement_with_density(
    melody: &Melody,
    params: &ArrangeParams<'_>,
    density: ArrangeDensity,
) -> Result<Arrangement> {
    let opts = ArrangeOptions {
        density,
        ..ArrangeOptions::default()
    };
    generate_arrangement_with_options(melody, params, &opts)
}

/// Generate an `Arrangement` with full creative options (density, harmony color, custom instrumentation).
pub fn generate_arrangement_with_options(
    melody: &Melody,
    params: &ArrangeParams<'_>,
    options: &ArrangeOptions,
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

    if let Some(parent) = params.parent {
        if parent.melody_id != melody.melody_id() {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "parentArrangementId does not belong to target melodyId",
            ));
        }
    }

    let specs = resolve_instrumentation(params.style, options.instrumentation.as_deref())?;
    let key = estimate_key_signature(melody);
    let mut candidates = build_candidate_chords(key, options.density, options.harmony_flavor);
    let diatonic_count = candidates.len();

    let parent_chords = params.parent.map_or(&[][..], |p| p.chords.as_slice());
    let slots_for = |bar| {
        let a = parent_chords.partition_point(|s| s.bar_index < bar);
        let b = parent_chords.partition_point(|s| s.bar_index <= bar);
        &parent_chords[a..b]
    };
    if !params.target_bars.is_empty()
        && params.parent.is_some_and(|p| {
            p.style != params.style
                || p.tracks.len() != specs.len()
                || specs.iter().any(|spec| {
                    !p.tracks
                        .iter()
                        .any(|t| t.role == spec.role && t.effective_timbre() == spec.timbre)
                })
        })
    {
        return Err(HumfolioError::new(
            ErrorCode::InvalidTransition,
            "local changes require matching style and instrumentation",
        ));
    }

    let n_bars = num_ordinary_bars as usize;
    let mut bar_locked_chord: Vec<Option<ChordSymbol>> = vec![None; n_bars];
    for bar_1 in 1..=num_ordinary_bars {
        let is_locked = fixed_set.contains(&bar_1) || !target_set.contains(&bar_1);
        if is_locked {
            if let Some(slot) = slots_for(bar_1).first() {
                bar_locked_chord[(bar_1 - 1) as usize] = Some(slot.chord);
                if !candidates.contains(&slot.chord) {
                    candidates.push(slot.chord);
                }
            }
        }
    }

    let harmony_profile =
        (derive_seed(melody.project_id(), 0, "harmony_profile", params.seed, 0) % 6) as u8;
    let n_cands = candidates.len();
    let mut dp = vec![vec![f64::NEG_INFINITY; n_cands]; n_bars];
    let mut back = vec![vec![0usize; n_cands]; n_bars];

    for t in 0..n_bars {
        let bar_1 = (t + 1) as u32;
        let bar_start = pickup + (t as u64) * bar_ticks;
        let bar_end = bar_start + bar_ticks;

        for (c_idx, &cand) in candidates.iter().enumerate() {
            if let Some(locked) = bar_locked_chord[t] {
                if cand != locked {
                    continue;
                }
            } else if c_idx >= diatonic_count {
                continue;
            }
            let fit = chord_melody_fit(
                melody,
                cand,
                bar_start,
                bar_end,
                t + 1 == n_bars,
                key,
                params.style,
                options.harmony_flavor,
                harmony_profile,
                params.seed,
                bar_1,
            );
            if t == 0 {
                let prior = style_opening_prior(cand, key, params.style, harmony_profile);
                dp[0][c_idx] = fit + prior;
            } else {
                let mut best_prev = f64::NEG_INFINITY;
                let mut best_p = 0usize;
                for (p_idx, &prev_c) in candidates.iter().enumerate() {
                    if !dp[t - 1][p_idx].is_finite() {
                        continue;
                    }
                    let previous = if bar_locked_chord[t - 1].is_some() {
                        slots_for(bar_1 - 1).last().map_or(prev_c, |s| s.chord)
                    } else {
                        prev_c
                    };
                    let tr = chord_transition(previous, cand, key, params.style, harmony_profile);
                    // Penalize sterile 2-chord ping-ponging (A -> B -> A) on non-final bars
                    // so multi-bar phrases develop genuine harmonic movement.
                    let ping_pong_pen =
                        if t >= 2 && t + 1 < n_bars && previous.root_pc != cand.root_pc {
                            let prev_prev = candidates[back[t - 1][p_idx]];
                            if prev_prev.root_pc == cand.root_pc {
                                0.55
                            } else {
                                0.0
                            }
                        } else {
                            0.0
                        };
                    let sc = dp[t - 1][p_idx] + tr - ping_pong_pen;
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

    let last_c = (0..n_cands)
        .max_by(|&a, &b| dp[n_bars - 1][a].total_cmp(&dp[n_bars - 1][b]))
        .unwrap_or(0);
    let mut chosen_idx = vec![0usize; n_bars];
    chosen_idx[n_bars - 1] = last_c;
    for t in (1..n_bars).rev() {
        chosen_idx[t - 1] = back[t][chosen_idx[t]];
    }

    let mut chords = Vec::with_capacity(n_bars);
    for t in 0..n_bars {
        let bar_1 = (t + 1) as u32;
        let bar_start = pickup + (t as u64) * bar_ticks;
        let is_fixed = fixed_set.contains(&bar_1);
        let is_frozen = !target_set.contains(&bar_1);

        if (is_fixed || is_frozen) && !slots_for(bar_1).is_empty() {
            chords.extend(slots_for(bar_1).iter().cloned().map(|mut s| {
                s.fixed = is_fixed;
                s
            }));
            continue;
        }

        let chosen = candidates[chosen_idx[t]];
        let alt = (0..n_cands)
            .filter(|&i| candidates[i].root_pc != chosen.root_pc && dp[t][i].is_finite())
            .max_by(|&a, &b| dp[t][a].total_cmp(&dp[t][b]))
            .map(|i| candidates[i]);

        let slot = ChordSlot {
            bar_index: bar_1,
            onset_tick: bar_start,
            duration_tick: bar_ticks,
            chord: chosen,
            alternative: alt,
            fixed: is_fixed,
        };
        let review = review::Review {
            melody,
            palette: &candidates[..diatonic_count],
            key,
            style: params.style,
            profile: harmony_profile,
        };
        if !is_fixed && options.density != ArrangeDensity::Sparse {
            if let Some(pair) = review.split(
                &slot,
                chords.last().map(|s| s.chord),
                chosen_idx.get(t + 1).map(|&i| candidates[i]),
            ) {
                chords.extend(pair);
                continue;
            }
        }
        chords.push(slot);
    }

    let freeze_mode = if params
        .parent
        .is_some_and(|p| p.style == params.style && !params.target_bars.is_empty())
    {
        FreezeMode::FreezeExterior
    } else {
        FreezeMode::RenderAll
    };
    let bass_presence = if specs.iter().any(|s| s.role == TrackRole::Bass) {
        BassPresence::Present
    } else {
        BassPresence::Absent
    };

    let tracks = specs
        .iter()
        .map(|spec| {
            build_track_with_local_freeze(
                melody,
                &chords,
                *spec,
                params,
                options.density,
                &target_set,
                freeze_mode,
                bass_presence,
            )
        })
        .collect();

    Ok(Arrangement {
        arrangement_id: params.arrangement_id.clone(),
        project_id: melody.project_id().to_string(),
        melody_id: melody.melody_id().to_string(),
        parent_arrangement_id: params.parent.map(|p| p.arrangement_id.clone()),
        style: params.style,
        density: options.density,
        harmony_flavor: options.harmony_flavor,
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
    let Some(slot) = parent.chords.iter().find(|c| c.bar_index == bar_index) else {
        return Err(HumfolioError::new(
            ErrorCode::InvalidTransition,
            format!("bar {bar_index} not found in arrangement"),
        ));
    };
    let Some(alt_chord) = slot.alternative else {
        return Err(HumfolioError::new(
            ErrorCode::InvalidTransition,
            format!("bar {bar_index} has no alternative chord"),
        ));
    };
    set_bar_chord(
        melody,
        parent,
        bar_index,
        alt_chord,
        new_arrangement_id,
        created_at,
    )
}

/// Set `bar_index` directly to any chosen `new_chord` and regenerate ONLY that bar's backing
/// events across every current backing track, freezing all exterior bars verbatim (`I-01 / T-S01`).
pub fn set_bar_chord(
    melody: &Melody,
    parent: &Arrangement,
    bar_index: u32,
    new_chord: ChordSymbol,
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
    if parent.fixed_bars.contains(&bar_index) {
        return Err(HumfolioError::new(
            ErrorCode::InvalidTransition,
            format!("bar {bar_index} is pinned; unpin before switching chord"),
        ));
    }

    let mut new_chords = parent.chords.clone();
    // Editing is bar-scoped. Collapse a proposed split into the requested full bar.
    let old_chord = new_chords[slot_pos].chord;
    new_chords[slot_pos].duration_tick = melody.meter().bar_ticks();
    if new_chords
        .get(slot_pos + 1)
        .is_some_and(|s| s.bar_index == bar_index)
    {
        new_chords.remove(slot_pos + 1);
    }
    new_chords[slot_pos].chord = new_chord;
    if old_chord != new_chord {
        new_chords[slot_pos].alternative = Some(old_chord);
    }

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

    let bass_presence = if parent.tracks.iter().any(|t| t.role == TrackRole::Bass) {
        BassPresence::Present
    } else {
        BassPresence::Absent
    };

    let tracks = parent
        .tracks
        .iter()
        .filter(|t| t.role.is_backing())
        .map(|track| {
            build_track_with_local_freeze(
                melody,
                &new_chords,
                BackingTrackSpec::new(track.role, track.effective_timbre()),
                &params,
                parent.density,
                &target_set,
                FreezeMode::FreezeExterior,
                bass_presence,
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
        harmony_flavor: parent.harmony_flavor,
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

/// Rebuild backing tracks for a custom `instrumentation` while keeping `parent.chords` intact!
/// Existing tracks whose `(role, timbre)` did not change are preserved verbatim (including mute/gain).
pub fn rebuild_arrangement_tracks(
    melody: &Melody,
    parent: &Arrangement,
    instrumentation: &[BackingTrackSpec],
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
    let specs = resolve_instrumentation(parent.style, Some(instrumentation))?;
    let all_bars: BTreeSet<u32> = parent.chords.iter().map(|c| c.bar_index).collect();
    let params = ArrangeParams {
        arrangement_id: new_arrangement_id.clone(),
        style: parent.style,
        seed: parent.seed,
        fixed_bars: parent.fixed_bars.clone(),
        target_bars: Vec::new(),
        parent: Some(parent),
        created_at,
    };

    let bass_presence = if specs.iter().any(|s| s.role == TrackRole::Bass) {
        BassPresence::Present
    } else {
        BassPresence::Absent
    };

    let mut tracks = Vec::with_capacity(specs.len());
    for spec in specs {
        if let Some(existing) = parent.tracks.iter().find(|t| t.role == spec.role) {
            if existing.effective_timbre() == spec.timbre && !existing.events.is_empty() {
                tracks.push(existing.clone());
                continue;
            }
            // Timbre changed on an existing role -> re-render with articulation awareness, keep gain & mute
            let mut rebuilt = build_track_with_local_freeze(
                melody,
                &parent.chords,
                spec,
                &params,
                parent.density,
                &all_bars,
                FreezeMode::RenderAll,
                bass_presence,
            );
            rebuilt.gain_db = existing.gain_db;
            rebuilt.muted = existing.muted;
            tracks.push(rebuilt);
        } else {
            tracks.push(build_track_with_local_freeze(
                melody,
                &parent.chords,
                spec,
                &params,
                parent.density,
                &all_bars,
                FreezeMode::RenderAll,
                bass_presence,
            ));
        }
    }

    Ok(Arrangement {
        arrangement_id: new_arrangement_id,
        project_id: melody.project_id().to_string(),
        melody_id: melody.melody_id().to_string(),
        parent_arrangement_id: Some(parent.arrangement_id.clone()),
        style: parent.style,
        density: parent.density,
        harmony_flavor: parent.harmony_flavor,
        lead_timbre: parent.lead_timbre,
        seed: parent.seed,
        template_version: TEMPLATE_VERSION.to_string(),
        chords: parent.chords.clone(),
        fixed_bars: parent.fixed_bars.clone(),
        tracks,
        favorited: false,
        created_at,
    })
}

fn resolve_instrumentation(
    style: Style,
    custom: Option<&[BackingTrackSpec]>,
) -> Result<Vec<BackingTrackSpec>> {
    let raw = match custom {
        Some(list) if !list.is_empty() => list.to_vec(),
        Some(_) => {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "select at least one backing instrument",
            ));
        }
        None => default_instrumentation_for_style(style),
    };
    let mut deduped = Vec::with_capacity(raw.len());
    let mut seen = BTreeSet::new();
    for spec in raw {
        if !spec.role.is_backing() {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "MelodyGuide cannot be added as a backing track",
            ));
        }
        if seen.insert(spec.role.midi_channel()) {
            let timbre = if spec.timbre.role() == spec.role {
                spec.timbre
            } else {
                TrackTimbre::default_for_role(spec.role)
            };
            deduped.push(BackingTrackSpec::new(spec.role, timbre));
        }
    }
    if deduped.is_empty() {
        return Err(HumfolioError::new(
            ErrorCode::InvalidTransition,
            "select at least one backing instrument",
        ));
    }
    Ok(deduped)
}

fn melody_shape(
    bar_notes: &[ScoreNote],
    all_notes: &[ScoreNote],
    start: u64,
    span: u64,
    phrase_idx: u32,
) -> MelodyShape {
    let (gmin, gmax) = all_notes.iter().fold((127u8, 0u8), |(lo, hi), n| {
        (lo.min(n.pitch), hi.max(n.pitch))
    });
    if bar_notes.is_empty() || span == 0 {
        return MelodyShape {
            contour: 0,
            peak_off: 0,
            gap_off: 0,
            gap_len: span.min(960),
            energy: 0,
            climax: false,
        };
    }

    let mut dur_sum = 0u64;
    let mut pos_sum = 0f64;
    for n in bar_notes {
        let d = n.duration_tick.min(span);
        let pos = if gmax > gmin {
            f64::from(n.pitch.saturating_sub(gmin)) * 100.0 / f64::from(gmax - gmin)
        } else {
            50.0
        };
        pos_sum += pos * d as f64;
        dur_sum += d;
    }
    let rel_pitch = if dur_sum > 0 {
        pos_sum / dur_sum as f64
    } else {
        50.0
    };

    let first_pitch = bar_notes[0].pitch;
    let last_note = bar_notes
        .iter()
        .max_by_key(|n| (n.onset_tick, n.pitch))
        .unwrap_or(&bar_notes[bar_notes.len() - 1]);
    let last_pitch = last_note.pitch;
    let diff = i16::from(last_pitch) - i16::from(first_pitch);
    let contour = if diff > 1 {
        1
    } else if diff < -1 {
        -1
    } else {
        0
    };

    let peak_note = bar_notes.iter().max_by_key(|n| (n.pitch, n.duration_tick));
    let peak_off = peak_note
        .map(|n| {
            n.onset_tick
                .saturating_sub(start)
                .min(span.saturating_sub(1))
        })
        .unwrap_or(0);
    let climax = bar_notes.iter().any(|n| n.pitch >= gmax.saturating_sub(1));

    // Real breath windows inside this chord slot, quantized inward to 16th-note bounds.
    let mut covered: Vec<(u64, u64)> = bar_notes
        .iter()
        .filter_map(|n| {
            let ns = n.onset_tick.max(start).min(start + span) - start;
            let ne = (n.onset_tick + n.duration_tick)
                .min(start + span)
                .saturating_sub(start);
            (ne > ns).then_some((ns, ne))
        })
        .collect();
    covered.sort_unstable_by_key(|c| c.0);

    let mut gaps: Vec<(u64, u64)> = Vec::new();
    let mut cursor = 0u64;
    for (cs, ce) in covered {
        if cs > cursor {
            gaps.push((cursor, cs));
        }
        cursor = cursor.max(ce);
    }
    if cursor < span {
        gaps.push((cursor, span));
    }

    let mut best_gap = (0u64, 0u64, 0u64);
    for (gs, ge) in gaps {
        let g0 = gs.div_ceil(120) * 120;
        let g1 = (ge / 120) * 120;
        if g1 > g0 && g1 - g0 >= 240 {
            let len = g1 - g0;
            if (len, g0) > (best_gap.2, best_gap.1) {
                best_gap = (g0, len, len);
            }
        }
    }

    let energy = ((rel_pitch - 50.0) / 10.0) as i16
        + if climax { 4 } else { 0 }
        + i16::from(phrase_idx >= 1);
    MelodyShape {
        contour,
        peak_off,
        gap_off: best_gap.0,
        gap_len: best_gap.1,
        energy: energy.clamp(-4, 10),
        climax,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal track builder threads arrangement context, freeze mode, and bass presence explicitly"
)]
fn build_track_with_local_freeze(
    melody: &Melody,
    chords: &[ChordSlot],
    spec: BackingTrackSpec,
    params: &ArrangeParams<'_>,
    density: ArrangeDensity,
    target_set: &BTreeSet<u32>,
    freeze_mode: FreezeMode,
    bass_presence: BassPresence,
) -> ArrangementTrack {
    let role = spec.role;
    let track_id = role.default_track_id();
    let name = role.default_name();
    let parent_track = if freeze_mode == FreezeMode::FreezeExterior {
        params
            .parent
            .and_then(|p| p.tracks.iter().find(|t| t.role == role))
    } else {
        None
    };

    let mut events = Vec::new();
    let total_bars = chords.last().map_or(0, |s| s.bar_index);

    for (slot_idx, slot) in chords.iter().enumerate() {
        let bar = slot.bar_index;
        // Freeze exterior bars verbatim from parent (`01 R08 / 02 §7.4 / T-S01`)
        if !target_set.contains(&bar) || slot.fixed {
            if let Some(pt) = parent_track {
                if slot.onset_tick
                    == melody.pickup_ticks() + u64::from(bar - 1) * melody.meter().bar_ticks()
                {
                    events.extend(pt.events.iter().filter(|e| e.bar_index == bar).cloned());
                }
                continue;
            }
        }
        let phrase_idx = (bar - 1) / 4;
        let phrase_seed = derive_seed(melody.project_id(), phrase_idx, track_id, params.seed, 0);
        let bar_seed = derive_seed(melody.project_id(), phrase_idx, track_id, params.seed, bar);
        let phrase_pos = if bar == total_bars {
            PhrasePos::FinalCadence
        } else if bar.is_multiple_of(4) {
            PhrasePos::PhraseEnd
        } else if bar % 4 == 1 {
            PhrasePos::PhraseStart
        } else {
            PhrasePos::Inner
        };

        let span = slot.duration_tick;
        let notes = melody.notes();
        let slot_end = slot.onset_tick + span;
        let first = notes.partition_point(|n| n.onset_tick + n.duration_tick <= slot.onset_tick);
        let last = notes.partition_point(|n| n.onset_tick < slot_end);
        let bar_notes = &notes[first..last];
        let shape = melody_shape(bar_notes, notes, slot.onset_tick, span, phrase_idx);
        let note_density = bar_notes.len() as f64 * TICKS_PER_QUARTER as f64 / span as f64;
        let busy = note_density > 2.4 || melody.bpm() >= 150;
        let activity = if shape.gap_len >= 360 {
            MelodyActivity::OpenTail
        } else if busy {
            MelodyActivity::Busy
        } else {
            MelodyActivity::Calm
        };
        let next_chord = chords.get(slot_idx + 1).map(|c| c.chord);

        let ctx = BarRenderCtx {
            slot,
            meter: melody.meter(),
            style: params.style,
            density,
            timbre: spec.timbre,
            phrase_pos,
            phrase_idx,
            activity,
            bass_presence,
            next_chord,
            shape,
            notes: bar_notes,
            phrase_seed,
            bar_seed,
        };
        let mut part = render_role_bar(role, &ctx);
        part.retain_mut(|e| {
            e.duration_tick = e.duration_tick.min(slot_end.saturating_sub(e.onset_tick));
            e.duration_tick > 0
        });
        review::voice(melody, role, &events, &mut part);
        part.sort_by_key(|e| (e.onset_tick, e.pitch, std::cmp::Reverse(e.duration_tick)));
        part.dedup_by_key(|e| (e.onset_tick, e.pitch));
        events.extend(part);
    }

    events.sort_by_key(|e| (e.onset_tick, e.pitch));
    ArrangementTrack {
        track_id: track_id.to_string(),
        name: name.to_string(),
        role,
        timbre: Some(spec.timbre),
        gain_db: parent_track.map_or_else(|| role.default_gain_db(params.style), |pt| pt.gain_db),
        muted: parent_track.is_some_and(|pt| pt.muted),
        events,
    }
}

fn push_unique_chord(out: &mut Vec<ChordSymbol>, chord: ChordSymbol) {
    if !out.contains(&chord) {
        out.push(chord);
    }
}

fn build_candidate_chords(
    key: KeySignature,
    density: ArrangeDensity,
    flavor: HarmonyFlavor,
) -> Vec<ChordSymbol> {
    let scale = key.scale_pcs();
    let tonic = key.tonic_pc;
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
    let mut out = Vec::with_capacity(28);
    for (&pc, &q) in scale.iter().zip(qualities.iter()) {
        push_unique_chord(&mut out, ChordSymbol::new(pc, q));
    }

    let include_sevenths = matches!(flavor, HarmonyFlavor::PopColor | HarmonyFlavor::JazzRich);
    let include_colors = flavor != HarmonyFlavor::Triads && density != ArrangeDensity::Sparse;

    if include_sevenths {
        for (degree, &triad) in qualities.iter().enumerate() {
            let seventh = (scale[(degree + 6) % 7] + 12 - scale[degree]) % 12;
            let quality = match (triad, seventh) {
                (ChordQuality::Major, 11) => ChordQuality::Major7,
                (ChordQuality::Major, 10) => ChordQuality::Dominant7,
                (ChordQuality::Minor, 10) => ChordQuality::Minor7,
                (ChordQuality::Diminished, 10) => ChordQuality::HalfDim7,
                _ => continue,
            };
            push_unique_chord(&mut out, ChordSymbol::new(scale[degree], quality));
        }
    }

    if include_colors {
        match key.mode {
            KeyMode::Major => {
                push_unique_chord(&mut out, ChordSymbol::new(scale[0], ChordQuality::Add9));
                push_unique_chord(&mut out, ChordSymbol::new(scale[3], ChordQuality::Add9));
                push_unique_chord(&mut out, ChordSymbol::new(scale[0], ChordQuality::Sus2));
                push_unique_chord(&mut out, ChordSymbol::new(scale[4], ChordQuality::Sus4));
                // Modal interchange & secondary dominants
                push_unique_chord(
                    &mut out,
                    ChordSymbol::new((tonic + 5) % 12, ChordQuality::Minor),
                );
                push_unique_chord(
                    &mut out,
                    ChordSymbol::new((tonic + 10) % 12, ChordQuality::Major),
                );
                push_unique_chord(
                    &mut out,
                    ChordSymbol::new((tonic + 4) % 12, ChordQuality::Dominant7),
                );
                push_unique_chord(
                    &mut out,
                    ChordSymbol::new((tonic + 2) % 12, ChordQuality::Dominant7),
                );
            }
            KeyMode::Minor => {
                push_unique_chord(&mut out, ChordSymbol::new(scale[2], ChordQuality::Add9));
                push_unique_chord(&mut out, ChordSymbol::new(scale[5], ChordQuality::Add9));
                push_unique_chord(&mut out, ChordSymbol::new(scale[0], ChordQuality::Sus2));
                push_unique_chord(&mut out, ChordSymbol::new(scale[4], ChordQuality::Sus4));
                // Harmonic minor V7 & Dorian IV
                push_unique_chord(
                    &mut out,
                    ChordSymbol::new((tonic + 7) % 12, ChordQuality::Dominant7),
                );
                push_unique_chord(
                    &mut out,
                    ChordSymbol::new((tonic + 5) % 12, ChordQuality::Major),
                );
            }
        }
    }

    if flavor == HarmonyFlavor::JazzRich {
        match key.mode {
            KeyMode::Major => {
                push_unique_chord(&mut out, ChordSymbol::new(scale[0], ChordQuality::Major9));
                push_unique_chord(&mut out, ChordSymbol::new(scale[3], ChordQuality::Major9));
                push_unique_chord(&mut out, ChordSymbol::new(scale[0], ChordQuality::Sixth));
                push_unique_chord(&mut out, ChordSymbol::new(scale[1], ChordQuality::Minor9));
                push_unique_chord(&mut out, ChordSymbol::new(scale[5], ChordQuality::Minor9));
                push_unique_chord(
                    &mut out,
                    ChordSymbol::new((tonic + 9) % 12, ChordQuality::Dominant7),
                );
            }
            KeyMode::Minor => {
                push_unique_chord(&mut out, ChordSymbol::new(scale[0], ChordQuality::Minor9));
                push_unique_chord(&mut out, ChordSymbol::new(scale[3], ChordQuality::Minor9));
                push_unique_chord(&mut out, ChordSymbol::new(scale[2], ChordQuality::Major9));
                push_unique_chord(&mut out, ChordSymbol::new(scale[5], ChordQuality::Major9));
            }
        }
    }
    out
}

#[expect(
    clippy::too_many_arguments,
    clippy::fn_params_excessive_bools,
    reason = "the fit score needs independent bar, key, style, flavor, profile, and seed inputs"
)]
fn chord_melody_fit(
    melody: &Melody,
    chord: ChordSymbol,
    bar_start: u64,
    bar_end: u64,
    is_final_bar: bool,
    key: KeySignature,
    style: Style,
    flavor: HarmonyFlavor,
    harmony_profile: u8,
    seed: u64,
    bar_index: u32,
) -> f64 {
    let chord_pcs = chord.pitch_classes();
    let scale = key.scale_pcs();
    let is_diatonic_chord = chord_pcs.iter().all(|pc| scale.contains(pc));
    let mut strong_fit = 0.0;
    let mut long_fit = 0.0;
    let mut color_bonus = 0.0;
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
            let interval = (pc + 12 - chord.root_pc) % 12;
            if matches!(interval, 2 | 9 | 10 | 11) {
                color_bonus += 0.22 * dur_beats;
            }
        } else {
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
        match chord.quality {
            ChordQuality::Major
            | ChordQuality::Minor
            | ChordQuality::Add9
            | ChordQuality::Sixth
            | ChordQuality::Major7
            | ChordQuality::Minor7
            | ChordQuality::Major9
            | ChordQuality::Minor9 => 4.2,
            _ => 0.4,
        }
    } else if is_final_bar {
        -1.0
    } else {
        0.0
    };

    // Harmonic flavor & profile coloring (mode-aware for both Major and Minor keys)
    let rel = (chord.root_pc + 12 - key.tonic_pc) % 12;
    let profile_bias = match (key.mode, harmony_profile, rel) {
        (KeyMode::Major, 0, 0 | 5 | 7) => 0.45, // Classic bright I-IV-V
        (KeyMode::Major, 1, 9 | 2) => 0.85,     // Emotional vi / ii bias
        (KeyMode::Major, 2, 4 | 9) => 0.85,     // Lyrical mediant iii / vi bias
        (KeyMode::Major, 3, 5 | 2) => 0.80,     // Warm subdominant IV / ii bias
        (KeyMode::Minor, 0, 0 | 8 | 10) => 0.55, // Classic rock/pop i-VI-VII
        (KeyMode::Minor, 1, 8 | 3 | 10) => 0.80, // Anthem VI-III-VII bias
        (KeyMode::Minor, 2, 0 | 5 | 8) => 0.75, // Ballad i-iv-VI bias
        (KeyMode::Minor, 3, 3 | 5 | 10) => 0.75, // Modal III-iv-VII bias
        (_, 4, _)
            if matches!(
                chord.quality,
                ChordQuality::Major7
                    | ChordQuality::Minor7
                    | ChordQuality::Major9
                    | ChordQuality::Minor9
                    | ChordQuality::Add9
                    | ChordQuality::Sus2
            ) =>
        {
            0.75
        }
        _ => 0.0,
    };

    // Deterministic per-bar exploration bonus ONLY on musically consonant chords so
    // "换个编曲" genuinely explores alternative harmonizations without picking clashing chords.
    let raw_hash = derive_seed(
        melody.project_id(),
        bar_index,
        "chord_var",
        seed,
        (u32::from(chord.root_pc) << 4) | chord_quality_tag(chord.quality),
    );
    let exploration = if clash < 0.75 && !is_final_bar {
        ((raw_hash % 100) as f64) * 0.011
    } else {
        ((raw_hash % 100) as f64) * 0.001
    };

    let base_tension = match (flavor, chord.quality) {
        (_, ChordQuality::Diminished) => 1.8,
        (_, ChordQuality::HalfDim7) => 0.85,
        (_, ChordQuality::Major | ChordQuality::Minor) => 0.0,
        (HarmonyFlavor::Triads, _) => 1.2,
        (HarmonyFlavor::PopColor, ChordQuality::Sus2 | ChordQuality::Sus4) => 0.35,
        (HarmonyFlavor::PopColor, ChordQuality::Add9 | ChordQuality::Sixth) => 0.18,
        (HarmonyFlavor::PopColor, _) => 0.28,
        (
            HarmonyFlavor::JazzRich,
            ChordQuality::Major7
            | ChordQuality::Minor7
            | ChordQuality::Dominant7
            | ChordQuality::Major9
            | ChordQuality::Minor9
            | ChordQuality::Sixth,
        ) => -0.45,
        (HarmonyFlavor::JazzRich, ChordQuality::Add9) => -0.25,
        (HarmonyFlavor::JazzRich, _) => 0.15,
    };

    let style_color_bias = match (style, chord.quality) {
        (
            Style::JazzLounge | Style::CityPop | Style::LofiChill,
            ChordQuality::Major7
            | ChordQuality::Minor7
            | ChordQuality::Major9
            | ChordQuality::Minor9
            | ChordQuality::Sixth
            | ChordQuality::Add9,
        ) if flavor != HarmonyFlavor::Triads => -0.30,
        (
            Style::Cinematic | Style::WarmStrings | Style::PianoBallad,
            ChordQuality::Add9 | ChordQuality::Sus2 | ChordQuality::Major7 | ChordQuality::Minor7,
        ) if flavor != HarmonyFlavor::Triads => -0.22,
        _ => 0.0,
    };

    let borrowed_tension = if is_diatonic_chord { 0.0 } else { 0.70 };

    strong_fit + long_fit + color_bonus + cadence_fit + profile_bias + exploration
        - clash
        - base_tension
        - style_color_bias
        - borrowed_tension
}

const fn chord_quality_tag(q: ChordQuality) -> u32 {
    match q {
        ChordQuality::Major => 0,
        ChordQuality::Minor => 1,
        ChordQuality::Diminished => 2,
        ChordQuality::Sus2 => 3,
        ChordQuality::Sus4 => 4,
        ChordQuality::Add9 => 5,
        ChordQuality::Sixth => 6,
        ChordQuality::Major7 => 7,
        ChordQuality::Minor7 => 8,
        ChordQuality::Dominant7 => 9,
        ChordQuality::HalfDim7 => 10,
        ChordQuality::Major9 => 11,
        ChordQuality::Minor9 => 12,
    }
}

fn style_opening_prior(
    chord: ChordSymbol,
    key: KeySignature,
    style: Style,
    harmony_profile: u8,
) -> f64 {
    let scale = key.scale_pcs();
    if !chord.pitch_classes().iter().all(|pc| scale.contains(pc)) {
        return -0.9;
    }
    let rel = (chord.root_pc + 12 - key.tonic_pc) % 12;
    let rich = matches!(
        chord.quality,
        ChordQuality::Major7
            | ChordQuality::Minor7
            | ChordQuality::Major9
            | ChordQuality::Minor9
            | ChordQuality::Sixth
            | ChordQuality::Add9
    );
    if key.mode == KeyMode::Minor {
        // Avoid opening bar 1 directly on a dominant V7/v unless the melody strongly requires it.
        if rel == 7 {
            return if chord.quality == ChordQuality::Dominant7 {
                -1.1
            } else {
                -0.45
            };
        }
        let base = match (style, rel) {
            (Style::CityPop | Style::LofiChill, 8 | 5 | 0) if rich => 1.35,
            (Style::JazzLounge, 0 | 5 | 8) if rich => 1.35,
            (Style::Cinematic, 0 | 8 | 3) => 1.25,
            (_, 0) => 1.3,
            (Style::LightPop | Style::AcousticGuitar | Style::PianoBallad, 8 | 3) => 0.85,
            (Style::PianoBallad | Style::WarmStrings, 5) => 0.70,
            _ => 0.0,
        };
        let shift = match (harmony_profile, rel) {
            (1, 8) => 0.80, // Start on VI
            (2, 3) => 0.65, // Start on III
            (3, 5) => 0.75, // Start on iv
            _ => 0.0,
        };
        return base + shift;
    }
    let base = match (style, rel) {
        (Style::CityPop | Style::LofiChill, 5 | 9 | 0) if rich => 1.35,
        (Style::CityPop | Style::LofiChill, 5 | 9) => 0.85,
        (Style::JazzLounge, 0 | 2 | 9) if rich => 1.35,
        (Style::JazzLounge, 0) => 1.1,
        (Style::Cinematic, 0 | 9 | 5) => 1.25,
        (_, 0) => 1.3,
        (Style::LightPop | Style::AcousticGuitar, 9) => 0.85,
        (Style::PianoBallad | Style::WarmStrings, 5) => 0.65,
        _ => 0.0,
    };
    let shift = match (harmony_profile, rel) {
        (1, 9) => 0.9,  // Start on relative minor vi
        (2, 4) => 0.6,  // Start on iii
        (3, 5) => 0.85, // Start on IV
        _ => 0.0,
    };
    base + shift
}

fn chord_transition(
    prev: ChordSymbol,
    next: ChordSymbol,
    key: KeySignature,
    style: Style,
    harmony_profile: u8,
) -> f64 {
    let interval = (next.root_pc + 12 - prev.root_pc) % 12;
    let scale = key.scale_pcs();
    let prev_diatonic = scale.contains(&prev.root_pc);
    let next_diatonic = scale.contains(&next.root_pc);

    let bass_leap_cost = match interval {
        0 | 5 | 7 => 0.0,
        2 | 10 | 3 | 9 => 0.2,
        _ => 0.8,
    };
    let frequent_change_cost = if prev == next {
        if harmony_profile == 5 {
            0.85
        } else if matches!(style, Style::CityPop | Style::JazzLounge | Style::LofiChill) {
            0.75
        } else if style == Style::LightPop {
            0.70
        } else {
            0.65
        }
    } else if harmony_profile == 5 {
        0.02
    } else if matches!(style, Style::LightPop | Style::CityPop | Style::JazzLounge) {
        0.08
    } else {
        0.12
    };

    let v_to_i_bonus = if prev.root_pc == (key.tonic_pc + 7) % 12 && next.root_pc == key.tonic_pc {
        1.1
    } else {
        0.0
    };
    let sec_dom_bonus = if prev.quality == ChordQuality::Dominant7 && !prev_diatonic {
        if interval == 5 && next_diatonic {
            1.25
        } else if interval == 1 || interval == 11 {
            0.2
        } else {
            -0.70
        }
    } else {
        0.0
    };
    let plagal_borrowed_bonus = if key.mode == KeyMode::Major && next.root_pc == key.tonic_pc {
        if prev.root_pc == (key.tonic_pc + 5) % 12 && prev.quality == ChordQuality::Minor {
            0.45
        } else if prev.root_pc == (key.tonic_pc + 10) % 12 && prev.quality == ChordQuality::Major {
            0.40
        } else {
            0.0
        }
    } else {
        0.0
    };
    let prev_rel = (prev.root_pc + 12 - key.tonic_pc) % 12;
    let next_rel = (next.root_pc + 12 - key.tonic_pc) % 12;
    let functional_bonus = match key.mode {
        KeyMode::Major
            if matches!(
                (prev_rel, next_rel),
                (2, 7) | (5, 7) | (9, 5) | (4, 9) | (0, 9) | (0, 5) | (7, 9)
            ) =>
        {
            0.40
        }
        KeyMode::Minor
            if matches!(
                (prev_rel, next_rel),
                (0, 8)
                    | (8, 3)
                    | (3, 10)
                    | (10, 0)
                    | (10, 3)
                    | (8, 10)
                    | (0, 10)
                    | (10, 8)
                    | (0, 5)
                    | (5, 3)
                    | (5, 10)
                    | (5, 7)
                    | (3, 7)
                    | (8, 7)
                    | (3, 5)
            ) =>
        {
            0.55
        }
        _ => 0.0,
    };
    let circle_bonus = if interval == 5 { 0.35 } else { 0.0 };
    v_to_i_bonus + sec_dom_bonus + plagal_borrowed_bonus + functional_bonus + circle_bonus
        - bass_leap_cost
        - frequent_change_cost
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
