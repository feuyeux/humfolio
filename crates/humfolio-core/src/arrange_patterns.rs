#![forbid(unsafe_code)]

//! Variation-driven bar pattern renderers for all 8 backing instrument roles
//! (`Piano`, `Keyboard`, `Guitar`, `Strings`, `Pad`, `Pluck`, `Bass`, `Drums`).

use crate::arrange_rhythm::{render_bass_bar, render_drums_bar, render_pad_bar, render_pluck_bar};
use crate::{
    ArrangeDensity, ChordSlot, Meter, Style, TrackEvent, TrackRole, TrackTimbre, TICKS_PER_QUARTER,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PhrasePos {
    Inner,
    PhraseEnd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MelodyActivity {
    Calm,
    Busy,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct BarRenderCtx<'a> {
    pub slot: &'a ChordSlot,
    pub meter: Meter,
    pub style: Style,
    pub density: ArrangeDensity,
    pub timbre: TrackTimbre,
    pub phrase_pos: PhrasePos,
    pub activity: MelodyActivity,
    pub phrase_seed: u64,
    pub bar_seed: u64,
}

/// Dispatch bar rendering for any backing `TrackRole`.
pub(crate) fn render_role_bar(role: TrackRole, ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    match role {
        TrackRole::Piano => render_piano_bar(ctx),
        TrackRole::Keyboard => render_keyboard_bar(ctx),
        TrackRole::Guitar => render_guitar_bar(ctx),
        TrackRole::Strings => render_strings_bar(ctx),
        TrackRole::Pad => render_pad_bar(ctx),
        TrackRole::Pluck => render_pluck_bar(ctx),
        TrackRole::Bass => render_bass_bar(ctx),
        TrackRole::Drums => render_drums_bar(ctx),
        TrackRole::MelodyGuide => Vec::new(),
    }
}

pub(crate) fn close_voicing(slot: &ChordSlot, base_lo: u8, inversion: usize) -> Vec<u8> {
    let pcs = slot.chord.pitch_classes();
    let mut notes: Vec<u8> = pcs
        .iter()
        .enumerate()
        .map(|(i, &pc)| {
            let p = base_lo + pc;
            if i > 0 && p < base_lo + 4 {
                p + 12
            } else {
                p
            }
        })
        .collect();
    notes.sort_unstable();
    let n = notes.len();
    if n > 1 {
        let rot = inversion % n;
        for note in notes.iter_mut().take(rot) {
            if *note + 12 <= 78 {
                *note += 12;
            }
        }
        notes.sort_unstable();
    }
    notes
}

pub(crate) fn clamped_vel(base: i16, seed: u64, spread: u64, lo: i16, hi: i16) -> u8 {
    let half = (spread / 2) as i16;
    let jitter = ((seed % spread.max(1)) as i16) - half;
    (base + jitter).clamp(lo, hi) as u8
}

/// Piano: 4 distinct accompaniment patterns (ballad arpeggio, undulating broken chord,
/// warm block pulse, syncopated 3-3-2 / lyrical waltz).
fn render_piano_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    let slot = ctx.slot;
    let bar_ticks = ctx.meter.bar_ticks();
    let variant = (ctx.phrase_seed % 4) as usize;
    let inv = ((ctx.phrase_seed / 4) % 3) as usize;
    let voicing = close_voicing(slot, 48, inv);
    let root_bass = 36 + slot.chord.root_pc;
    let pcs = slot.chord.pitch_classes();
    let fifth_interval = pcs.get(2).map_or(7, |&p| (p + 12 - pcs[0]) % 12);
    let fifth_bass = root_bass + fifth_interval;
    let mut ev = Vec::new();
    let vel = |b: i16| clamped_vel(b, ctx.bar_seed, 7, 42, 106);

    // Left hand bass foundation
    ev.push(TrackEvent {
        bar_index: slot.bar_index,
        pitch: root_bass,
        onset_tick: slot.onset_tick,
        duration_tick: bar_ticks.min(960),
        velocity: vel(74),
    });
    if ctx.density == ArrangeDensity::Full
        || (ctx.density == ArrangeDensity::Balanced && variant >= 2)
    {
        let lh_off = match ctx.meter {
            Meter::FourFour if variant == 3 => 720u64,
            Meter::FourFour => 960u64,
            Meter::ThreeFour => 480u64,
        };
        let lh_dur = (bar_ticks.saturating_sub(lh_off)).min(960);
        if lh_dur > 0 {
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: if variant == 2 {
                    root_bass + 12
                } else {
                    fifth_bass
                },
                onset_tick: slot.onset_tick + lh_off,
                duration_tick: lh_dur,
                velocity: vel(62),
            });
        }
    }

    // Phrase end or Sparse: distinct rolled/spread voicing variants
    if ctx.phrase_pos == PhrasePos::PhraseEnd || ctx.density == ArrangeDensity::Sparse {
        let roll_step = match variant {
            0 => 120u64,
            1 => 60u64,
            2 => 0u64, // warm simultaneous block chord
            _ => 180u64,
        };
        for (i, &p) in voicing.iter().take(4).enumerate() {
            let offset = (i as u64) * roll_step;
            if offset < bar_ticks {
                ev.push(TrackEvent {
                    bar_index: slot.bar_index,
                    pitch: p,
                    onset_tick: slot.onset_tick + offset,
                    duration_tick: bar_ticks.saturating_sub(offset).min(1440),
                    velocity: vel(if i == 0 { 66 } else { 60 }),
                });
            }
        }
        if ctx.density == ArrangeDensity::Sparse && variant == 3 && bar_ticks >= 1440 {
            if let Some(&top) = voicing.last() {
                ev.push(TrackEvent {
                    bar_index: slot.bar_index,
                    pitch: top,
                    onset_tick: slot.onset_tick + 960,
                    duration_tick: 480,
                    velocity: vel(54),
                });
            }
        }
        return ev;
    }

    // Variant 2: Warm rhythmic block-chord comping (pop ballad feel)
    if variant == 2 {
        let hits: &[(u64, u64)] = match (ctx.meter, ctx.density) {
            (Meter::FourFour, ArrangeDensity::Full) => {
                &[(0, 480), (480, 480), (960, 480), (1440, 240), (1680, 240)]
            }
            (Meter::FourFour, _) => &[(0, 480), (480, 480), (960, 480), (1440, 480)],
            (Meter::ThreeFour, ArrangeDensity::Full) => {
                &[(0, 480), (480, 480), (960, 240), (1200, 240)]
            }
            (Meter::ThreeFour, _) => &[(0, 480), (480, 480), (960, 480)],
        };
        for &(off, dur) in hits {
            for (vi, &p) in voicing.iter().take(3).enumerate() {
                ev.push(TrackEvent {
                    bar_index: slot.bar_index,
                    pitch: p,
                    onset_tick: slot.onset_tick + off,
                    duration_tick: dur.min(bar_ticks.saturating_sub(off)),
                    velocity: vel(if off == 0 { 68 } else { 57 + (vi as i16) * 2 }),
                });
            }
        }
        return ev;
    }

    // Variant 3: Modern syncopated 3-3-2 feel (4/4) or waltz pulse (3/4)
    if variant == 3 {
        let hits: &[(u64, u64, usize)] = match (ctx.meter, ctx.density) {
            (Meter::FourFour, ArrangeDensity::Full) => &[
                (0, 360, 0),
                (240, 240, 2),
                (720, 360, 1),
                (960, 240, 2),
                (1440, 480, 0),
                (1680, 240, 2),
            ],
            (Meter::FourFour, _) => &[(0, 480, 0), (720, 480, 1), (1440, 480, 2)],
            (Meter::ThreeFour, ArrangeDensity::Full) => {
                &[(0, 480, 0), (480, 240, 1), (720, 240, 2), (960, 480, 1)]
            }
            (Meter::ThreeFour, _) => &[(0, 480, 0), (480, 480, 1), (960, 480, 2)],
        };
        for &(off, dur, top_idx) in hits {
            if off >= bar_ticks {
                continue;
            }
            let d = dur.min(bar_ticks - off);
            for (vi, &p) in voicing.iter().take(3).enumerate() {
                if vi == 0 || vi == top_idx % voicing.len().min(3) {
                    ev.push(TrackEvent {
                        bar_index: slot.bar_index,
                        pitch: p,
                        onset_tick: slot.onset_tick + off,
                        duration_tick: d,
                        velocity: vel(if off == 0 { 70 } else { 60 }),
                    });
                }
            }
        }
        return ev;
    }

    // Variants 0 & 1: Flowing broken arpeggios with distinct contours
    let steps: &[usize] = match (ctx.meter, variant) {
        (Meter::FourFour, 0) => &[0, 1, 2, 1, 0, 2, 1, 2],
        (Meter::FourFour, _) => &[0, 2, 1, 2, 3, 2, 1, 2],
        (Meter::ThreeFour, 0) => &[0, 1, 2, 1, 2, 1],
        (Meter::ThreeFour, _) => &[0, 2, 1, 3, 2, 1],
    };
    let step_dur = 240u64;
    for (idx, &vi) in steps.iter().enumerate() {
        let mut p = voicing[vi % voicing.len()];
        if vi >= voicing.len() && p + 12 <= 79 {
            p += 12;
        }
        let onset = slot.onset_tick + (idx as u64) * step_dur;
        if onset + step_dur <= slot.onset_tick + bar_ticks {
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: p,
                onset_tick: onset,
                duration_tick: if ctx.density == ArrangeDensity::Full {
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

/// Keyboard (Rhodes EP / FM EP / Warm Organ): 4 distinct comping grooves & voicing inversions.
fn render_keyboard_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    let slot = ctx.slot;
    let bar_ticks = ctx.meter.bar_ticks();
    let variant = (ctx.phrase_seed % 4) as usize;
    let inv = ((ctx.phrase_seed / 4) % 3) as usize;
    let voicing = close_voicing(slot, 54, inv);
    let mut ev = Vec::new();
    let vel = |b: i16| clamped_vel(b, ctx.bar_seed, 7, 46, 104);

    // WarmOrgan leans slightly smoother and more sustained
    let is_organ = ctx.timbre == TrackTimbre::WarmOrgan;

    let hits: &[(u64, u64)] = match (ctx.meter, ctx.phrase_pos, ctx.density, variant) {
        // Phrase ends breathe cleanly with 2 variants
        (Meter::FourFour, PhrasePos::PhraseEnd, ArrangeDensity::Sparse, _) => &[(0, 960)],
        (Meter::FourFour, PhrasePos::PhraseEnd, ArrangeDensity::Full, 0 | 2) => {
            &[(0, 960), (960, 480), (1440, 480)]
        }
        (Meter::FourFour, PhrasePos::PhraseEnd, ArrangeDensity::Full, _) => {
            &[(0, 720), (720, 480), (1200, 720)]
        }
        (Meter::FourFour, PhrasePos::PhraseEnd, _, 0 | 1) => &[(0, 960)],
        (Meter::FourFour, PhrasePos::PhraseEnd, _, _) => &[(0, 720), (960, 720)],
        (Meter::ThreeFour, PhrasePos::PhraseEnd, ArrangeDensity::Full, _) => {
            &[(0, 720), (720, 480)]
        }
        (Meter::ThreeFour, PhrasePos::PhraseEnd, _, _) => &[(0, 720)],

        // 4/4 Sparse (always 1-2 hits)
        (Meter::FourFour, PhrasePos::Inner, ArrangeDensity::Sparse, 0) => &[(0, 960), (960, 480)],
        (Meter::FourFour, PhrasePos::Inner, ArrangeDensity::Sparse, 1) => &[(0, 720), (1200, 480)],
        (Meter::FourFour, PhrasePos::Inner, ArrangeDensity::Sparse, 2) => &[(0, 1440)],
        (Meter::FourFour, PhrasePos::Inner, ArrangeDensity::Sparse, _) => {
            &[(240, 720), (1200, 480)]
        }

        // 4/4 Balanced (3-4 hits, 4 distinct grooves)
        (Meter::FourFour, PhrasePos::Inner, ArrangeDensity::Balanced, 0) => {
            &[(0, 360), (720, 240), (1200, 480)]
        }
        (Meter::FourFour, PhrasePos::Inner, ArrangeDensity::Balanced, 1) => {
            &[(0, 480), (480, 240), (960, 480), (1440, 240)]
        }
        (Meter::FourFour, PhrasePos::Inner, ArrangeDensity::Balanced, 2) => {
            &[(0, 720), (960, 360), (1440, 360)]
        }
        (Meter::FourFour, PhrasePos::Inner, ArrangeDensity::Balanced, _) => {
            &[(240, 240), (720, 240), (1200, 240), (1680, 240)]
        }

        // 4/4 Full (5-6 hits, always strictly denser than Sparse)
        (Meter::FourFour, PhrasePos::Inner, ArrangeDensity::Full, 0) => {
            &[(0, 360), (480, 240), (720, 240), (1200, 360), (1680, 240)]
        }
        (Meter::FourFour, PhrasePos::Inner, ArrangeDensity::Full, 1) => &[
            (0, 240),
            (480, 240),
            (720, 240),
            (960, 360),
            (1440, 240),
            (1680, 240),
        ],
        (Meter::FourFour, PhrasePos::Inner, ArrangeDensity::Full, 2) => {
            &[(0, 480), (480, 240), (960, 240), (1200, 240), (1440, 480)]
        }
        (Meter::FourFour, PhrasePos::Inner, ArrangeDensity::Full, _) => &[
            (0, 240),
            (240, 240),
            (720, 240),
            (960, 240),
            (1200, 240),
            (1680, 240),
        ],

        // 3/4 patterns
        (Meter::ThreeFour, PhrasePos::Inner, ArrangeDensity::Sparse, 0 | 2) => &[(0, 960)],
        (Meter::ThreeFour, PhrasePos::Inner, ArrangeDensity::Sparse, _) => &[(0, 480), (960, 480)],
        (Meter::ThreeFour, PhrasePos::Inner, ArrangeDensity::Balanced, 0 | 1) => {
            &[(0, 360), (720, 480)]
        }
        (Meter::ThreeFour, PhrasePos::Inner, ArrangeDensity::Balanced, _) => {
            &[(0, 480), (480, 360), (960, 360)]
        }
        (Meter::ThreeFour, PhrasePos::Inner, ArrangeDensity::Full, 0 | 2) => {
            &[(0, 360), (480, 360), (960, 360)]
        }
        (Meter::ThreeFour, PhrasePos::Inner, ArrangeDensity::Full, _) => {
            &[(0, 240), (480, 240), (720, 240), (960, 240), (1200, 240)]
        }
    };

    for &(off, dur) in hits {
        if off >= bar_ticks {
            continue;
        }
        let clipped_dur = if is_organ {
            (dur + 120).min(bar_ticks - off)
        } else {
            dur.min(bar_ticks - off)
        };
        for &p in &voicing {
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: p,
                onset_tick: slot.onset_tick + off,
                duration_tick: clipped_dur,
                velocity: vel(if off == 0 { 74 } else { 66 }),
            });
        }
    }
    ev
}

/// Guitar (Steel / Nylon / Clean Electric): 4 distinct techniques
/// (fingerpicking, Travis-roll, acoustic strum, syncopated broken chord).
fn render_guitar_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    let slot = ctx.slot;
    let bar_ticks = ctx.meter.bar_ticks();
    let beat = TICKS_PER_QUARTER;
    let variant = (ctx.phrase_seed % 4) as usize;
    let mut voices: Vec<u8> = slot
        .chord
        .pitch_classes()
        .into_iter()
        .map(|pc| 50 + ((pc + 10) % 12))
        .collect();
    voices.sort_unstable();
    let top = voices.len().saturating_sub(1);
    let mid = 1.min(top);
    let vel = |b: i16| clamped_vel(b, ctx.bar_seed, 5, 44, 96);

    // Variant 2: Rhythmic acoustic strumming (slight 20-tick strum roll across strings)
    if variant == 2 && ctx.density != ArrangeDensity::Sparse {
        let strums: &[(u64, u64, bool)] = match (ctx.meter, ctx.phrase_pos, ctx.density) {
            (Meter::FourFour, PhrasePos::PhraseEnd, _) => &[(0, 960, true), (960, 720, true)],
            (Meter::FourFour, PhrasePos::Inner, ArrangeDensity::Full) => &[
                (0, 480, true),
                (480, 240, true),
                (720, 240, false),
                (1200, 240, false),
                (1440, 240, true),
                (1680, 240, false),
            ],
            (Meter::FourFour, PhrasePos::Inner, _) => &[
                (0, 480, true),
                (720, 240, false),
                (960, 480, true),
                (1440, 360, false),
            ],
            (Meter::ThreeFour, PhrasePos::PhraseEnd, _) => &[(0, 960, true)],
            (Meter::ThreeFour, PhrasePos::Inner, ArrangeDensity::Full) => &[
                (0, 480, true),
                (480, 240, true),
                (720, 240, false),
                (960, 480, true),
            ],
            (Meter::ThreeFour, PhrasePos::Inner, _) => {
                &[(0, 480, true), (480, 480, false), (960, 480, true)]
            }
        };
        let mut events = Vec::new();
        for &(off, dur, down) in strums {
            if off >= bar_ticks {
                continue;
            }
            let n = voices.len();
            for i in 0..n {
                let pitch = if down { voices[i] } else { voices[n - 1 - i] };
                let roll = (i as u64) * 18;
                if off + roll < bar_ticks {
                    events.push(TrackEvent {
                        bar_index: slot.bar_index,
                        pitch,
                        onset_tick: slot.onset_tick + off + roll,
                        duration_tick: dur.min(bar_ticks - (off + roll)),
                        velocity: vel(if down { 67 } else { 56 }),
                    });
                }
            }
        }
        return events;
    }

    // Fingerpicking / Travis-roll / Syncopated pluck patterns in eighth-note steps
    let busy = ctx.activity == MelodyActivity::Busy;
    let phrase_end = ctx.phrase_pos == PhrasePos::PhraseEnd;
    let pattern: &[(u64, usize)] = match (ctx.density, phrase_end, variant) {
        (ArrangeDensity::Sparse, _, 0 | 2) => &[(0, 0), (4, mid)],
        (ArrangeDensity::Sparse, _, 1) => &[(0, 0), (3, top), (6, mid)],
        (ArrangeDensity::Sparse, _, _) => &[(0, 0), (2, top), (4, mid)],

        (ArrangeDensity::Balanced, true, 0 | 2) => &[(0, 0), (2, mid), (4, top)],
        (ArrangeDensity::Balanced, true, _) => &[(0, 0), (2, top), (4, mid)],
        (ArrangeDensity::Balanced, false, 0) if busy => &[(0, 0), (2, mid), (4, top)],
        (ArrangeDensity::Balanced, false, 0) => &[(0, 0), (2, mid), (4, top), (6, mid)],
        (ArrangeDensity::Balanced, false, 1) => {
            &[(0, 0), (1, mid), (2, top), (4, 0), (5, mid), (6, top)]
        }
        (ArrangeDensity::Balanced, false, _) => &[(0, 0), (3, top), (4, mid), (6, top)],

        (ArrangeDensity::Full, true, 0 | 2) => &[(0, 0), (1, mid), (2, top), (4, mid)],
        (ArrangeDensity::Full, true, _) => &[(0, 0), (2, mid), (3, top), (4, 0), (6, top)],
        (ArrangeDensity::Full, false, 0) => &[
            (0, 0),
            (1, mid),
            (2, top),
            (3, mid),
            (4, 0),
            (5, top),
            (6, mid),
            (7, top),
        ],
        (ArrangeDensity::Full, false, 1) => &[
            (0, 0),
            (1, top),
            (2, mid),
            (3, top),
            (4, 0),
            (5, mid),
            (6, top),
            (7, mid),
        ],
        (ArrangeDensity::Full, false, _) => &[
            (0, 0),
            (1, mid),
            (3, top),
            (4, 0),
            (5, mid),
            (6, top),
            (7, mid),
        ],
    };

    let mut events = Vec::with_capacity(pattern.len());
    for (idx, &(step, vi)) in pattern.iter().enumerate() {
        let off = step * beat / 2;
        if off >= bar_ticks {
            break;
        }
        let next_off = pattern
            .get(idx + 1)
            .map_or(bar_ticks, |&(next, _)| next * beat / 2)
            .min(bar_ticks);
        let space = next_off.saturating_sub(off).max(120);
        events.push(TrackEvent {
            bar_index: slot.bar_index,
            pitch: voices[vi.min(top)],
            onset_tick: slot.onset_tick + off,
            duration_tick: (space.min(beat * 3 / 2) * 7 / 8).min(bar_ticks - off),
            velocity: vel(if idx == 0 { 67 } else { 58 }),
        });
    }
    events
}

/// Strings (Ensemble / Slow Strings / Pizzicato): 4 orchestral textures.
fn render_strings_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    let slot = ctx.slot;
    let bar_ticks = ctx.meter.bar_ticks();
    let variant = (ctx.phrase_seed % 4) as usize;
    let pcs = slot.chord.pitch_classes();
    let vel = |b: i16| clamped_vel(b, ctx.bar_seed, 5, 36, 92);
    let base_vel = match ctx.density {
        ArrangeDensity::Sparse => 48,
        ArrangeDensity::Balanced => 58,
        ArrangeDensity::Full => 66,
    };

    let mut ev = Vec::new();

    // Pizzicato timbre OR variant 3 (in non-sparse) renders rhythmic plucked strings
    if ctx.timbre == TrackTimbre::PizzicatoStrings
        || (variant == 3
            && ctx.density != ArrangeDensity::Sparse
            && ctx.timbre != TrackTimbre::SlowStrings)
    {
        let voicing = close_voicing(slot, 55, variant);
        let beat = TICKS_PER_QUARTER;
        let beats = bar_ticks / beat;
        for b in 0..beats {
            let off = b * beat;
            let pitch = voicing[(b as usize) % voicing.len()];
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch,
                onset_tick: slot.onset_tick + off,
                duration_tick: 200.min(bar_ticks - off),
                velocity: vel(if b == 0 { base_vel + 8 } else { base_vel }),
            });
            if ctx.density == ArrangeDensity::Full && b % 2 == 1 {
                let hi_p = voicing[((b as usize) + 1) % voicing.len()];
                if off + 240 < bar_ticks {
                    ev.push(TrackEvent {
                        bar_index: slot.bar_index,
                        pitch: hi_p,
                        onset_tick: slot.onset_tick + off + 240,
                        duration_tick: 180.min(bar_ticks - off - 240),
                        velocity: vel(base_vel - 4),
                    });
                }
            }
        }
        return ev;
    }

    // Variant 1: Two-half-bar swelling harmony with upper counter-step
    if variant == 1 && bar_ticks >= 960 && ctx.density != ArrangeDensity::Sparse {
        let half = bar_ticks / 2;
        let v_count = if ctx.density == ArrangeDensity::Full {
            3
        } else {
            2
        };
        for (i, &pc) in pcs.iter().take(v_count).enumerate() {
            let p1 = 55 + ((pc + 5) % 12);
            let p2 = if i == v_count - 1 {
                55 + ((pcs[(i + 1) % pcs.len()] + 5) % 12)
            } else {
                p1
            };
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: p1,
                onset_tick: slot.onset_tick,
                duration_tick: half,
                velocity: vel(base_vel),
            });
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: p2,
                onset_tick: slot.onset_tick + half,
                duration_tick: bar_ticks - half,
                velocity: vel(base_vel + 4),
            });
        }
        return ev;
    }

    // Variant 2: Cello root anchor + upper moving voice
    if variant == 2 && bar_ticks >= 960 {
        let root_cello = 48 + slot.chord.root_pc;
        ev.push(TrackEvent {
            bar_index: slot.bar_index,
            pitch: root_cello,
            onset_tick: slot.onset_tick,
            duration_tick: bar_ticks,
            velocity: vel(base_vel - 2),
        });
        let third_pc = pcs.get(1).copied().unwrap_or(slot.chord.root_pc);
        let fifth_pc = pcs.get(2).copied().unwrap_or(third_pc);
        let half = bar_ticks / 2;
        ev.push(TrackEvent {
            bar_index: slot.bar_index,
            pitch: 60 + ((third_pc + 12) % 12),
            onset_tick: slot.onset_tick,
            duration_tick: half,
            velocity: vel(base_vel + 2),
        });
        ev.push(TrackEvent {
            bar_index: slot.bar_index,
            pitch: 60 + ((fifth_pc + 12) % 12),
            onset_tick: slot.onset_tick + half,
            duration_tick: bar_ticks - half,
            velocity: vel(base_vel),
        });
        return ev;
    }

    // Variant 0 (default): Warm sustained orchestral ensemble pad
    let voices = match ctx.density {
        ArrangeDensity::Sparse => 2,
        ArrangeDensity::Balanced => 3,
        ArrangeDensity::Full => pcs.len().min(4),
    };
    for &pc in pcs.iter().take(voices) {
        let pitch = 55 + ((pc + 5) % 12);
        ev.push(TrackEvent {
            bar_index: slot.bar_index,
            pitch,
            onset_tick: slot.onset_tick,
            duration_tick: bar_ticks,
            velocity: vel(base_vel),
        });
    }
    if ctx.density == ArrangeDensity::Full {
        if let Some(&root_pc) = pcs.first() {
            ev.push(TrackEvent {
                bar_index: slot.bar_index,
                pitch: 48 + root_pc,
                onset_tick: slot.onset_tick,
                duration_tick: bar_ticks,
                velocity: vel(base_vel - 6),
            });
        }
    }
    ev
}
