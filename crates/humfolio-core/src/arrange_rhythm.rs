#![forbid(unsafe_code)]

//! Variation-driven, style-aware bar renderers for pad, pluck/harp, walking/funk bass,
//! and expanded multi-kit drums with sectional crashes, ghost notes, and cascading tom fills.

use crate::arrange_patterns::{
    approach_pitch, chord_voicing, clamped_vel, phrase_lift, BarRenderCtx, MelodyActivity,
    PhrasePos, VoicingSpread,
};
use crate::{ArrangeDensity, Meter, Style, TrackEvent, TrackTimbre, TICKS_PER_QUARTER};

/// Atmospheric Synth Pad (`WarmPad` / `DreamPad` / `ChoirPad`): staggered bloom & open voicings.
pub(crate) fn render_pad_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    let slot = ctx.slot;
    let bar_ticks = ctx.meter.bar_ticks();
    let variant = (ctx.phrase_seed % 3) as usize;
    let voicing = chord_voicing(
        slot,
        52,
        (ctx.phrase_seed % 2) as usize,
        VoicingSpread::Open,
    );
    let lift = phrase_lift(ctx.phrase_idx, ctx.phrase_pos);
    let vel = |b: i16| clamped_vel(b + lift, ctx.bar_seed, 5, 34, 86);
    let base_v = match ctx.density {
        ArrangeDensity::Sparse => 46,
        ArrangeDensity::Balanced => 55,
        ArrangeDensity::Full => 62,
    };
    let mut ev = Vec::new();
    let push = |ev: &mut Vec<TrackEvent>, pitch: u8, off: u64, dur: u64, v: u8| {
        if off < bar_ticks && dur > 0 {
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch,
                onset_tick: slot.onset_tick + off,
                duration_tick: dur.min(bar_ticks - off),
                velocity: v,
            });
        }
    };

    if ctx.phrase_pos == PhrasePos::FinalCadence {
        for &p in voicing.iter().take(4) {
            push(&mut ev, p, 0, bar_ticks, vel(base_v - 2));
        }
        return ev;
    }

    let register_lift = if ctx.phrase_idx >= 1 && ctx.style == Style::Cinematic {
        12u8
    } else {
        0u8
    };
    match variant {
        0 => {
            let count = if ctx.density == ArrangeDensity::Sparse {
                2
            } else {
                voicing.len().min(4)
            };
            for (i, &p) in voicing.iter().take(count).enumerate() {
                let bloom_off = if i >= 2 && ctx.density != ArrangeDensity::Sparse {
                    480u64.min(bar_ticks / 2)
                } else {
                    0u64
                };
                let target = if i >= 2 && p + register_lift <= 79 {
                    p + register_lift
                } else {
                    p
                };
                push(
                    &mut ev,
                    target,
                    bloom_off,
                    bar_ticks.saturating_sub(bloom_off),
                    vel(base_v - if i == 0 { 2 } else { 0 }),
                );
            }
        }
        1 => {
            if let Some(&low) = voicing.first() {
                push(&mut ev, low, 0, bar_ticks, vel(base_v - 4));
            }
            let bloom_off = if ctx.density == ArrangeDensity::Sparse {
                0
            } else {
                480u64.min(bar_ticks / 2)
            };
            for &p in voicing.iter().skip(1).take(3) {
                let target = if p + register_lift <= 79 {
                    p + register_lift
                } else {
                    p
                };
                push(
                    &mut ev,
                    target,
                    bloom_off,
                    bar_ticks.saturating_sub(bloom_off),
                    vel(base_v + 2),
                );
            }
        }
        _ => {
            let half = (bar_ticks / 2).max(480);
            for &p in voicing.iter().take(2) {
                push(&mut ev, p, 0, bar_ticks, vel(base_v - 2));
            }
            if let Some(&top) = voicing.last() {
                if half < bar_ticks {
                    let target = if top + register_lift <= 79 {
                        top + register_lift
                    } else {
                        top
                    };
                    push(&mut ev, target, half, bar_ticks - half, vel(base_v + 4));
                }
            }
        }
    }
    ev
}

/// Pluck / Decorative Harp, Celesta, Marimba: sweeping harp arpeggios, music-box `OpenTail`
/// ornaments, and warm marimba ostinatos.
pub(crate) fn render_pluck_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    let slot = ctx.slot;
    let bar_ticks = ctx.meter.bar_ticks();
    let variant = (ctx.phrase_seed % 4) as usize;
    let voicing = chord_voicing(slot, 60, variant, VoicingSpread::Close);
    let lift = phrase_lift(ctx.phrase_idx, ctx.phrase_pos);
    let vel = |b: i16| clamped_vel(b + lift, ctx.bar_seed, 7, 40, 94);
    let mut ev = Vec::new();
    let push = |ev: &mut Vec<TrackEvent>, pitch: u8, off: u64, dur: u64, v: u8| {
        if off < bar_ticks && dur > 0 {
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch,
                onset_tick: slot.onset_tick + off,
                duration_tick: dur.min(bar_ticks - off),
                velocity: v,
            });
        }
    };

    // Orchestral Harp cascading 16th-note sweep on phrase turns and Cinematic
    if ctx.timbre == TrackTimbre::OrchestralHarp
        && (matches!(
            ctx.phrase_pos,
            PhrasePos::PhraseStart | PhrasePos::PhraseEnd | PhrasePos::FinalCadence
        ) || ctx.style == Style::Cinematic)
        && ctx.density != ArrangeDensity::Sparse
    {
        let n_notes = if ctx.density == ArrangeDensity::Full {
            8usize
        } else {
            6usize
        };
        for i in 0..n_notes {
            let base = voicing[i % voicing.len()];
            let oct = if i >= voicing.len() && base + 12 <= 81 {
                12
            } else {
                0
            };
            push(
                &mut ev,
                base + oct,
                (i as u64) * 120,
                540,
                vel(54 + (i as i16) * 2),
            );
        }
        return ev;
    }

    // Celesta music-box ornament concentrated in OpenTail & phrase ends (leaves vocal space!)
    if ctx.timbre == TrackTimbre::Celesta && ctx.activity == MelodyActivity::OpenTail {
        let off_base = 960u64.min(bar_ticks / 2);
        let picks: &[(u64, usize)] = match ctx.density {
            ArrangeDensity::Sparse => &[(0, 2)],
            ArrangeDensity::Balanced => &[(0, 2), (240, 1), (480, 0)],
            ArrangeDensity::Full => &[(0, 0), (120, 1), (240, 2), (480, 3)],
        };
        for &(rel, vi) in picks {
            let p = voicing[vi % voicing.len()];
            push(&mut ev, p, off_base + rel, 360, vel(56));
        }
        return ev;
    }

    let steps: &[(u64, usize)] = match (ctx.density, variant) {
        (ArrangeDensity::Sparse, 0 | 2) => &[(0, 0), (240, 1), (480, 2)],
        (ArrangeDensity::Sparse, _) => &[(480, 2), (1440, 1)],
        (ArrangeDensity::Balanced, 0) => &[(0, 0), (120, 1), (240, 2), (960, 1), (1200, 2)],
        (ArrangeDensity::Balanced, 1) => &[(480, 2), (720, 1), (1440, 2), (1680, 0)],
        (ArrangeDensity::Balanced, 2) => &[(0, 0), (480, 1), (720, 2), (960, 1), (1440, 2)],
        (ArrangeDensity::Balanced, _) => &[(0, 2), (240, 1), (480, 0), (960, 2), (1440, 1)],
        (ArrangeDensity::Full, 0 | 2) => &[
            (0, 0),
            (120, 1),
            (240, 2),
            (480, 1),
            (720, 2),
            (960, 0),
            (1200, 1),
            (1440, 2),
            (1680, 1),
        ],
        (ArrangeDensity::Full, _) => &[
            (0, 2),
            (240, 1),
            (480, 0),
            (720, 2),
            (960, 1),
            (1200, 2),
            (1440, 0),
            (1680, 2),
        ],
    };
    let dur_base = match ctx.timbre {
        TrackTimbre::OrchestralHarp => 480u64,
        TrackTimbre::Celesta => 360u64,
        _ => 220u64,
    };
    for &(off, vi) in steps {
        push(
            &mut ev,
            voicing[vi % voicing.len()],
            off,
            dur_base,
            vel(if off == 0 { 66 } else { 56 }),
        );
    }
    ev
}

/// Bass (Finger / Acoustic Upright / Synth Bass): walking jazz bass, funky CityPop octave bass,
/// contrabass swells, and smooth approach tones leading cleanly into the next chord.
pub(crate) fn render_bass_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    let slot = ctx.slot;
    let bar_ticks = ctx.meter.bar_ticks();
    let beat = TICKS_PER_QUARTER;
    let beats = slot.duration_tick / beat;
    let pcs = slot.chord.pitch_classes();
    let root = 36 + slot.chord.root_pc;
    let third = 36 + pcs.get(1).copied().unwrap_or(slot.chord.root_pc);
    let fifth = 36 + pcs.get(2).copied().unwrap_or(slot.chord.root_pc);
    let oct = root + 12;
    let variant = (ctx.phrase_seed % 4) as usize;
    let lift = phrase_lift(ctx.phrase_idx, ctx.phrase_pos);
    let velocity = clamped_vel(80 + lift, ctx.bar_seed, 5, 58, 102);

    if ctx.phrase_pos == PhrasePos::FinalCadence {
        return vec![TrackEvent {
            bar_index: slot.bar_index,
            pitch: root,
            onset_tick: slot.onset_tick,
            duration_tick: slot.duration_tick,
            velocity,
        }];
    }

    let approach = ctx
        .next_chord
        .filter(|n| n.root_pc != slot.chord.root_pc && ctx.density != ArrangeDensity::Sparse)
        .map(|n| approach_pitch(slot.chord.root_pc, n.root_pc, 36));

    // Steps are in eighth-note subdivisions (0..beats*2)
    let mut steps: Vec<(u64, u8)> = match ctx.style {
        Style::JazzLounge => match (ctx.meter, ctx.density) {
            (Meter::FourFour, ArrangeDensity::Sparse) => {
                vec![(0, root), (4, fifth)]
            }
            (Meter::FourFour, ArrangeDensity::Balanced) => {
                vec![
                    (0, root),
                    (2, third),
                    (4, fifth),
                    (6, approach.unwrap_or(third)),
                ]
            }
            (Meter::FourFour, ArrangeDensity::Full) => vec![
                (0, root),
                (2, third),
                (4, fifth),
                (6, approach.unwrap_or(third)),
                (7, approach.unwrap_or(fifth)),
            ],
            (Meter::ThreeFour, ArrangeDensity::Sparse) => vec![(0, root)],
            (Meter::ThreeFour, ArrangeDensity::Balanced) => {
                vec![(0, root), (2, third), (4, approach.unwrap_or(fifth))]
            }
            (Meter::ThreeFour, ArrangeDensity::Full) => vec![
                (0, root),
                (2, third),
                (4, fifth),
                (5, approach.unwrap_or(third)),
            ],
        },
        Style::CityPop => match ctx.density {
            ArrangeDensity::Sparse => vec![(0, root), (4, oct)],
            ArrangeDensity::Balanced => {
                vec![
                    (0, root),
                    (2, oct),
                    (3, fifth),
                    (6, approach.unwrap_or(fifth)),
                ]
            }
            ArrangeDensity::Full => vec![
                (0, root),
                (1, root),
                (2, oct),
                (3, fifth),
                (5, oct),
                (6, approach.unwrap_or(fifth)),
            ],
        },
        Style::Cinematic | Style::WarmStrings => {
            if ctx.density == ArrangeDensity::Sparse || ctx.phrase_idx == 0 {
                vec![(0, root)]
            } else {
                vec![
                    (0, root),
                    (
                        4,
                        if variant.is_multiple_of(2) {
                            fifth
                        } else {
                            oct
                        },
                    ),
                ]
            }
        }
        Style::LofiChill => match ctx.density {
            ArrangeDensity::Sparse => vec![(0, root)],
            ArrangeDensity::Balanced => vec![(0, root), (4, fifth), (7, approach.unwrap_or(root))],
            ArrangeDensity::Full => vec![
                (0, root),
                (3, fifth),
                (4, root),
                (7, approach.unwrap_or(fifth)),
            ],
        },
        _ => match (ctx.density, variant) {
            (ArrangeDensity::Sparse, 0 | 2) => vec![(0, root)],
            (ArrangeDensity::Sparse, _) => vec![(0, root), (6, fifth)],

            (ArrangeDensity::Balanced, 0) => vec![(0, root), (3, fifth), (4, root)],
            (ArrangeDensity::Balanced, 1) => vec![(0, root), (3, fifth), (4, root), (6, fifth)],
            (ArrangeDensity::Balanced, 2) => vec![(0, root), (2, third), (4, fifth), (6, third)],
            (ArrangeDensity::Balanced, _) => vec![(0, root), (3, root), (4, oct), (6, fifth)],

            (ArrangeDensity::Full, 0) => {
                vec![(0, root), (3, fifth), (5, oct), (6, root), (7, fifth)]
            }
            (ArrangeDensity::Full, 1) => vec![
                (0, root),
                (2, fifth),
                (3, root),
                (4, third),
                (6, fifth),
                (7, root),
            ],
            (ArrangeDensity::Full, 2) => vec![
                (0, root),
                (2, third),
                (4, fifth),
                (5, oct),
                (6, fifth),
                (7, third),
            ],
            (ArrangeDensity::Full, _) => vec![
                (0, root),
                (1, root),
                (3, fifth),
                (4, oct),
                (6, fifth),
                (7, oct),
            ],
        },
    };

    if let (Some(appr), Some(last)) = (approach, steps.last_mut()) {
        if last.0 >= 6 && !matches!(ctx.style, Style::Cinematic | Style::WarmStrings) {
            last.1 = appr;
        }
    }

    let mut events = Vec::with_capacity(steps.len());
    for (idx, &(step, pitch)) in steps.iter().enumerate() {
        let off = step * beat / 2;
        if off >= slot.duration_tick || off >= bar_ticks || step >= beats * 2 {
            break;
        }
        let next = steps
            .get(idx + 1)
            .map_or(beats * 2, |&(s, _)| s)
            .min(beats * 2);
        events.push(TrackEvent {
            bar_index: slot.bar_index,
            pitch,
            onset_tick: slot.onset_tick + off,
            duration_tick: ((next - step).min(5) * beat / 2).min(bar_ticks - off),
            velocity: if idx == 0 {
                velocity
            } else {
                velocity.saturating_sub(8)
            },
        });
    }
    events
}

/// Drums (`PopKit` / `SoftBrushKit` / `ElectronicKit`): expanded 13-piece GM kit with
/// sectional crash cymbals, ghost snare notes, shaker layer, swung Jazz ride, CityPop funk,
/// Lofi boom-bap, and cascading 3-tom phrase-end fills (`T-S01`: strictly bounded to bar end).
pub(crate) fn render_drums_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    const KICK: u8 = 36;
    const RIM: u8 = 37;
    const SNARE: u8 = 38;
    const CLAP: u8 = 39;
    const CLOSED_HH: u8 = 42;
    const PEDAL_HH: u8 = 44;
    const TOM_LOW: u8 = 45;
    const OPEN_HH: u8 = 46;
    const TOM_MID: u8 = 47;
    const CRASH: u8 = 49;
    const TOM_HI: u8 = 50;
    const RIDE: u8 = 51;
    const SHAKER: u8 = 54;

    let slot = ctx.slot;
    let bar_ticks = ctx.meter.bar_ticks();
    let variant = (ctx.phrase_seed % 4) as usize;
    let vel_j = ((ctx.bar_seed % 5) as i16) - 2;
    let lift = phrase_lift(ctx.phrase_idx, ctx.phrase_pos);
    let is_brush = ctx.timbre == TrackTimbre::SoftBrushKit;
    let is_elec = ctx.timbre == TrackTimbre::ElectronicKit;
    let backbeat = if is_brush {
        RIM
    } else if is_elec && variant % 2 == 1 {
        CLAP
    } else {
        SNARE
    };
    let timekeeper = if is_brush || variant == 2 {
        RIDE
    } else {
        CLOSED_HH
    };
    let soft_adj: i16 = if is_brush { -12 } else { 0 };

    let mut ev = Vec::new();
    let push = |ev: &mut Vec<TrackEvent>, pitch: u8, off: u64, dur: u64, base_v: i16| {
        if off + dur <= bar_ticks {
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch,
                onset_tick: slot.onset_tick + off,
                duration_tick: dur,
                velocity: (base_v + lift + soft_adj + vel_j).clamp(32, 114) as u8,
            });
        }
    };

    // Final cadence: clean cymbal shimmer + grounded kick (no busy fill)
    if ctx.phrase_pos == PhrasePos::FinalCadence {
        push(&mut ev, KICK, 0, 220, 88);
        push(
            &mut ev,
            if is_brush { RIDE } else { CRASH },
            0,
            bar_ticks.min(960),
            66,
        );
        return ev;
    }

    // Sectional Crash on phrase 2+ downbeats (or bar 1 in Full pop/citypop)
    let want_crash = (ctx.phrase_pos == PhrasePos::PhraseStart && ctx.phrase_idx >= 1)
        || (slot.bar_index == 1
            && ctx.density == ArrangeDensity::Full
            && matches!(ctx.style, Style::LightPop | Style::CityPop));
    if want_crash && !is_brush {
        push(&mut ev, CRASH, 0, 480, 74);
    }

    // Style-specific Drums: JazzLounge swung ride & pedal hi-hat
    if ctx.style == Style::JazzLounge {
        let ride_hits: &[u64] = match ctx.meter {
            Meter::FourFour if ctx.density == ArrangeDensity::Sparse => &[0, 480, 960, 1440],
            Meter::FourFour => &[0, 480, 800, 960, 1440, 1760],
            Meter::ThreeFour if ctx.density == ArrangeDensity::Sparse => &[0, 480, 960],
            Meter::ThreeFour => &[0, 480, 800, 960],
        };
        for (i, &off) in ride_hits.iter().enumerate() {
            push(
                &mut ev,
                RIDE,
                off,
                160,
                if i.is_multiple_of(2) { 64 } else { 48 },
            );
        }
        push(&mut ev, KICK, 0, 160, 70);
        if ctx.meter == Meter::FourFour {
            push(&mut ev, PEDAL_HH, 480, 100, 56);
            push(&mut ev, PEDAL_HH, 1440, 100, 56);
        } else {
            push(&mut ev, PEDAL_HH, 480, 100, 54);
        }
        if ctx.density != ArrangeDensity::Sparse {
            push(&mut ev, backbeat, 960, 110, 48);
        }
        if ctx.phrase_pos == PhrasePos::PhraseEnd && ctx.density != ArrangeDensity::Sparse {
            push(&mut ev, TOM_HI, bar_ticks.saturating_sub(240), 110, 58);
            push(&mut ev, SNARE, bar_ticks.saturating_sub(120), 110, 62);
        }
        return ev;
    }

    // Style-specific Drums: CityPop driving 16th hi-hat, shaker & clap-layered backbeat
    if ctx.style == Style::CityPop {
        match ctx.meter {
            Meter::FourFour => {
                let hh_step = if ctx.density == ArrangeDensity::Full {
                    120u64
                } else if ctx.density == ArrangeDensity::Balanced {
                    240u64
                } else {
                    480u64
                };
                let count = bar_ticks / hh_step;
                for s in 0..count {
                    push(
                        &mut ev,
                        CLOSED_HH,
                        s * hh_step,
                        90,
                        if s.is_multiple_of(2) { 64 } else { 44 },
                    );
                }
                if ctx.density != ArrangeDensity::Sparse {
                    for off in [240u64, 720, 1200, 1680] {
                        push(&mut ev, SHAKER, off, 90, 46);
                    }
                }
                push(&mut ev, KICK, 0, 180, 96);
                push(&mut ev, KICK, 960, 180, 88);
                if ctx.density != ArrangeDensity::Sparse {
                    push(&mut ev, KICK, 1200, 150, 78);
                }
                push(&mut ev, SNARE, 480, 180, 84);
                push(&mut ev, CLAP, 480, 160, 72);
                push(&mut ev, SNARE, 1440, 180, 86);
                push(&mut ev, CLAP, 1440, 160, 74);
                if ctx.phrase_pos == PhrasePos::PhraseEnd {
                    push(&mut ev, TOM_HI, 1560, 110, 78);
                    push(&mut ev, TOM_MID, 1680, 110, 82);
                    push(&mut ev, TOM_LOW, 1800, 110, 84);
                }
            }
            Meter::ThreeFour => {
                let hh_step = if ctx.density == ArrangeDensity::Sparse {
                    480u64
                } else {
                    240u64
                };
                for s in 0..(bar_ticks / hh_step) {
                    push(
                        &mut ev,
                        CLOSED_HH,
                        s * hh_step,
                        90,
                        if s.is_multiple_of(2) { 62 } else { 44 },
                    );
                }
                push(&mut ev, KICK, 0, 180, 92);
                push(&mut ev, SNARE, 480, 160, 78);
                push(&mut ev, CLAP, 960, 150, 70);
            }
        }
        return ev;
    }

    // Style-specific Drums: LofiChill laid-back boom-bap pocket
    if ctx.style == Style::LofiChill {
        let hh_step = if ctx.density == ArrangeDensity::Sparse {
            480u64
        } else {
            240u64
        };
        for s in 0..(bar_ticks / hh_step) {
            push(
                &mut ev,
                CLOSED_HH,
                s * hh_step,
                100,
                if s.is_multiple_of(2) { 58 } else { 40 },
            );
        }
        push(&mut ev, KICK, 0, 180, 88);
        if ctx.meter == Meter::FourFour {
            push(&mut ev, backbeat, 480, 170, 74);
            if ctx.density != ArrangeDensity::Sparse {
                push(&mut ev, KICK, 840, 160, 78);
            }
            if ctx.density == ArrangeDensity::Full {
                push(&mut ev, KICK, 1080, 150, 70);
                push(&mut ev, SNARE, 1320, 90, 40);
            }
            push(&mut ev, backbeat, 1440, 170, 76);
        } else {
            push(&mut ev, backbeat, 480, 160, 70);
            push(&mut ev, KICK, 720, 160, 74);
            push(&mut ev, backbeat, 960, 160, 70);
        }
        return ev;
    }

    // Default / LightPop: 4 distinct grooves + ghost snare + shaker + 3-tom cascading fills
    match ctx.meter {
        Meter::FourFour => {
            let hh_step = if ctx.density == ArrangeDensity::Sparse {
                480u64
            } else {
                240u64
            };
            let hh_count = bar_ticks / hh_step;
            for step in 0..hh_count {
                let is_open = ctx.density == ArrangeDensity::Full
                    && variant == 1
                    && step == hh_count - 1
                    && !is_brush;
                push(
                    &mut ev,
                    if is_open { OPEN_HH } else { timekeeper },
                    step * hh_step,
                    120,
                    if step.is_multiple_of(2) { 68 } else { 50 },
                );
            }
            if ctx.density == ArrangeDensity::Full {
                for off in [240u64, 720, 1200, 1680] {
                    push(&mut ev, SHAKER, off, 90, 42);
                }
                if variant == 3 {
                    push(&mut ev, CLOSED_HH, 600, 90, 44);
                    push(&mut ev, CLOSED_HH, 1560, 90, 44);
                }
            }

            // Subtle ghost snare hits for human groove in Balanced/Full
            if ctx.density != ArrangeDensity::Sparse && !is_brush {
                push(&mut ev, SNARE, 360, 80, 40);
                if ctx.density == ArrangeDensity::Full {
                    push(&mut ev, SNARE, 1320, 80, 42);
                }
            }

            match variant {
                0 => {
                    push(&mut ev, KICK, 0, 180, 92);
                    push(&mut ev, backbeat, 480, 180, 82);
                    push(&mut ev, KICK, 960, 180, 86);
                    if ctx.density == ArrangeDensity::Full {
                        push(&mut ev, KICK, 1200, 150, 74);
                    }
                    push(&mut ev, backbeat, 1440, 180, 84);
                }
                1 => {
                    push(&mut ev, KICK, 0, 180, 92);
                    push(&mut ev, backbeat, 480, 180, 82);
                    if ctx.density != ArrangeDensity::Sparse {
                        push(&mut ev, KICK, 720, 150, 78);
                    }
                    push(&mut ev, KICK, 1200, 150, 84);
                    push(&mut ev, backbeat, 1440, 180, 86);
                }
                2 => {
                    push(&mut ev, KICK, 0, 180, 84);
                    push(&mut ev, RIM, 480, 160, 74);
                    push(&mut ev, KICK, 960, 180, 78);
                    if ctx.density == ArrangeDensity::Full {
                        push(&mut ev, KICK, 1200, 150, 70);
                    }
                    push(&mut ev, RIM, 1440, 160, 76);
                }
                _ => {
                    push(&mut ev, KICK, 0, 180, 92);
                    push(&mut ev, backbeat, 480, 180, 82);
                    if ctx.density != ArrangeDensity::Sparse {
                        push(&mut ev, KICK, 480, 160, 76);
                    }
                    push(&mut ev, KICK, 960, 180, 88);
                    push(&mut ev, backbeat, 1440, 180, 84);
                    if ctx.density == ArrangeDensity::Full {
                        push(&mut ev, KICK, 1440, 160, 76);
                    }
                }
            }

            // Cascading 3-tom phrase-end fills
            if ctx.phrase_pos == PhrasePos::PhraseEnd {
                match ctx.bar_seed % 3 {
                    0 => {
                        push(&mut ev, TOM_HI, 1560, 110, 76);
                        push(&mut ev, TOM_MID, 1680, 110, 80);
                        push(&mut ev, TOM_LOW, 1800, 110, 84);
                    }
                    1 => {
                        push(&mut ev, SNARE, 1560, 110, 72);
                        push(&mut ev, TOM_MID, 1680, 110, 78);
                        push(&mut ev, KICK, 1800, 110, 84);
                    }
                    _ => {
                        push(&mut ev, TOM_MID, 1560, 110, 74);
                        push(&mut ev, TOM_LOW, 1680, 110, 78);
                        push(&mut ev, SNARE, 1800, 110, 86);
                    }
                }
            }
        }
        Meter::ThreeFour => {
            let hh_step = if ctx.density == ArrangeDensity::Sparse {
                480u64
            } else {
                240u64
            };
            let hh_count = bar_ticks / hh_step;
            for step in 0..hh_count {
                push(
                    &mut ev,
                    timekeeper,
                    step * hh_step,
                    120,
                    if step.is_multiple_of(2) { 64 } else { 48 },
                );
            }
            push(&mut ev, KICK, 0, 180, 90);
            if variant.is_multiple_of(2) {
                push(&mut ev, backbeat, 480, 180, 74);
                push(&mut ev, backbeat, 960, 180, 70);
            } else {
                push(&mut ev, RIM, 480, 160, 70);
                push(&mut ev, KICK, 720, 150, 74);
                push(&mut ev, backbeat, 960, 180, 76);
            }
            if ctx.density == ArrangeDensity::Full {
                push(&mut ev, KICK, 1200, 120, 70);
            }
            if ctx.phrase_pos == PhrasePos::PhraseEnd {
                push(&mut ev, TOM_MID, 1200, 120, 76);
                push(&mut ev, TOM_LOW, 1320, 120, 82);
            }
        }
    }
    ev
}
