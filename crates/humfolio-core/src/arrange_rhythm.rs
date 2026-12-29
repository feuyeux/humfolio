#![forbid(unsafe_code)]

//! Variation-driven bar renderers for pad, decorative pluck/harp, bass, and drum tracks.

use crate::arrange_patterns::{clamped_vel, close_voicing, BarRenderCtx, PhrasePos};
use crate::{ArrangeDensity, Meter, Style, TrackEvent, TrackTimbre, TICKS_PER_QUARTER};

/// Atmospheric Synth Pad (`WarmPad` / `DreamPad` / `ChoirPad`): 3 lush voicings.
pub(crate) fn render_pad_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    let slot = ctx.slot;
    let bar_ticks = ctx.meter.bar_ticks();
    let variant = (ctx.phrase_seed % 3) as usize;
    let pcs = slot.chord.pitch_classes();
    let vel = |b: i16| clamped_vel(b, ctx.bar_seed, 5, 34, 84);
    let base_v = match ctx.density {
        ArrangeDensity::Sparse => 46,
        ArrangeDensity::Balanced => 55,
        ArrangeDensity::Full => 62,
    };
    let mut ev = Vec::new();
    match variant {
        0 => {
            let count = if ctx.density == ArrangeDensity::Sparse {
                2
            } else {
                3
            };
            for (i, &pc) in pcs.iter().take(count).enumerate() {
                let p = if i == 0 { 48 + pc } else { 60 + pc };
                ev.push(TrackEvent {
                    bar_index: slot.bar_index,
                    pitch: p,
                    onset_tick: slot.onset_tick,
                    duration_tick: bar_ticks,
                    velocity: vel(base_v),
                });
            }
        }
        1 => {
            let p_low = 52 + ((pcs[0] + 8) % 12);
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: p_low,
                onset_tick: slot.onset_tick,
                duration_tick: bar_ticks,
                velocity: vel(base_v - 4),
            });
            let bloom_off = if ctx.density == ArrangeDensity::Sparse {
                0
            } else {
                480.min(bar_ticks / 2)
            };
            for &pc in pcs.iter().skip(1).take(2) {
                ev.push(TrackEvent {
                    bar_index: slot.bar_index,
                    pitch: 62 + ((pc + 10) % 12),
                    onset_tick: slot.onset_tick + bloom_off,
                    duration_tick: bar_ticks.saturating_sub(bloom_off),
                    velocity: vel(base_v + 2),
                });
            }
        }
        _ => {
            let half = (bar_ticks / 2).max(480);
            for &pc in pcs.iter().take(2) {
                ev.push(TrackEvent {
                    bar_index: slot.bar_index,
                    pitch: 50 + ((pc + 10) % 12),
                    onset_tick: slot.onset_tick,
                    duration_tick: bar_ticks,
                    velocity: vel(base_v - 2),
                });
            }
            if let Some(&top_pc) = pcs.last() {
                if half < bar_ticks {
                    ev.push(TrackEvent {
                        bar_index: slot.bar_index,
                        pitch: 64 + ((top_pc + 8) % 12),
                        onset_tick: slot.onset_tick + half,
                        duration_tick: bar_ticks - half,
                        velocity: vel(base_v + 4),
                    });
                }
            }
        }
    }
    ev
}

/// Pluck / Decorative Harp, Celesta, Marimba: 4 musical ornament patterns leaving vocal space.
pub(crate) fn render_pluck_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    let slot = ctx.slot;
    let bar_ticks = ctx.meter.bar_ticks();
    let variant = (ctx.phrase_seed % 4) as usize;
    let voicing = close_voicing(slot, 60, variant);
    let vel = |b: i16| clamped_vel(b, ctx.bar_seed, 7, 42, 92);
    let mut ev = Vec::new();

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
        if off >= bar_ticks {
            continue;
        }
        ev.push(TrackEvent {
            bar_index: slot.bar_index,
            pitch: voicing[vi % voicing.len()],
            onset_tick: slot.onset_tick + off,
            duration_tick: dur_base.min(bar_ticks - off),
            velocity: vel(if off == 0 { 66 } else { 56 }),
        });
    }
    ev
}

/// Bass (Finger / Acoustic Upright / Synth Bass): 4 distinct musical basslines.
pub(crate) fn render_bass_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    let slot = ctx.slot;
    let beat = TICKS_PER_QUARTER;
    let beats = slot.duration_tick / beat;
    let pcs = slot.chord.pitch_classes();
    let root = 36 + slot.chord.root_pc;
    let third = 36 + pcs.get(1).copied().unwrap_or(slot.chord.root_pc);
    let fifth = 36 + pcs.get(2).copied().unwrap_or(slot.chord.root_pc);
    let oct = root + 12;
    let variant = (ctx.phrase_seed % 4) as usize;
    let velocity = clamped_vel(80, ctx.bar_seed, 5, 60, 100);

    let steps: Vec<(u64, u8)> = match (ctx.density, variant) {
        (ArrangeDensity::Sparse, 0 | 2) => vec![(0, root)],
        (ArrangeDensity::Sparse, _) => vec![(0, root), (6, fifth)],

        (ArrangeDensity::Balanced, 0) => match ctx.style {
            Style::LightPop => vec![(0, root), (4, fifth)],
            _ => vec![(0, root), (4, fifth)],
        },
        (ArrangeDensity::Balanced, 1) => vec![(0, root), (3, fifth), (4, root), (6, fifth)],
        (ArrangeDensity::Balanced, 2) => vec![(0, root), (2, third), (4, fifth), (6, third)],
        (ArrangeDensity::Balanced, _) => vec![(0, root), (3, root), (4, oct), (6, fifth)],

        (ArrangeDensity::Full, 0) => vec![(0, root), (3, fifth), (5, oct), (6, root)],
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
    };

    let mut events = Vec::with_capacity(steps.len());
    for (idx, &(step, pitch)) in steps.iter().enumerate() {
        if step >= beats * 2 {
            break;
        }
        let next = steps
            .get(idx + 1)
            .map_or(beats * 2, |&(s, _)| s)
            .min(beats * 2);
        events.push(TrackEvent {
            bar_index: slot.bar_index,
            pitch,
            onset_tick: slot.onset_tick + step * beat / 2,
            duration_tick: (next - step).min(5) * beat / 2,
            velocity: if idx == 0 {
                velocity
            } else {
                velocity.saturating_sub(8)
            },
        });
    }
    events
}

/// Drums (`PopKit` / `SoftBrushKit` / `ElectronicKit`): 4 grooves + 3 phrase-end fills,
/// strictly bounded within `[slot.onset_tick, slot.onset_tick + bar_ticks]` (`T-S01`).
pub(crate) fn render_drums_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    const KICK: u8 = 36;
    const RIM: u8 = 37;
    const SNARE: u8 = 38;
    const CLAP: u8 = 39;
    const CLOSED_HH: u8 = 42;
    const OPEN_HH: u8 = 46;
    const TOM_MID: u8 = 47;
    const RIDE: u8 = 51;

    let slot = ctx.slot;
    let bar_ticks = ctx.meter.bar_ticks();
    let variant = (ctx.phrase_seed % 4) as usize;
    let vel_j = ((ctx.bar_seed % 5) as i16) - 2;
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
                velocity: (base_v + soft_adj + vel_j).clamp(36, 112) as u8,
            });
        }
    };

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
            if ctx.density == ArrangeDensity::Full && variant == 3 {
                push(&mut ev, CLOSED_HH, 600, 90, 44);
                push(&mut ev, CLOSED_HH, 1560, 90, 44);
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

            if ctx.phrase_pos == PhrasePos::PhraseEnd {
                match ctx.bar_seed % 3 {
                    0 => {
                        push(&mut ev, TOM_MID, 1680, 120, 78);
                        push(&mut ev, SNARE, 1800, 120, 86);
                    }
                    1 => {
                        push(&mut ev, SNARE, 1560, 120, 72);
                        push(&mut ev, TOM_MID, 1680, 120, 78);
                        push(&mut ev, KICK, 1800, 120, 84);
                    }
                    _ => {
                        push(&mut ev, TOM_MID, 1560, 120, 74);
                        push(&mut ev, TOM_MID, 1680, 120, 78);
                        push(&mut ev, SNARE, 1800, 120, 86);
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
                push(&mut ev, SNARE, 1320, 120, 82);
            }
        }
    }
    ev
}
