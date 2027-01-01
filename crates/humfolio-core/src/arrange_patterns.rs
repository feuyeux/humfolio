#![forbid(unsafe_code)]

//! Variation-driven, style-aware, phrase-dynamic bar pattern renderers for all 8 backing roles
//! (`Piano`, `Keyboard`, `Guitar`, `Strings`, `Pad`, `Pluck`, `Bass`, `Drums`).

use crate::arrange_rhythm::{render_bass_bar, render_drums_bar, render_pad_bar, render_pluck_bar};
use crate::{
    ArrangeDensity, ChordQuality, ChordSlot, ChordSymbol, Meter, Style, TrackEvent, TrackRole,
    TrackTimbre, TICKS_PER_QUARTER,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PhrasePos {
    PhraseStart,
    Inner,
    PhraseEnd,
    FinalCadence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MelodyActivity {
    OpenTail,
    Calm,
    Busy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BassPresence {
    Present,
    Absent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VoicingSpread {
    Close,
    Open,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StrumDir {
    Down,
    Up,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct BarRenderCtx<'a> {
    pub slot: &'a ChordSlot,
    pub meter: Meter,
    pub style: Style,
    pub density: ArrangeDensity,
    pub timbre: TrackTimbre,
    pub phrase_pos: PhrasePos,
    pub phrase_idx: u32,
    pub activity: MelodyActivity,
    pub bass_presence: BassPresence,
    #[expect(dead_code, reason = "reserved for forward voice-leading context")]
    pub prev_chord: Option<ChordSymbol>,
    pub next_chord: Option<ChordSymbol>,
    #[expect(dead_code, reason = "reserved for register-aware answering motifs")]
    pub bar_melody_center: Option<u8>,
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

/// Smooth leading approach pitch (diatonic/chromatic half-step) toward `next_root`.
pub(crate) fn approach_pitch(cur_root: u8, next_root: u8, base_oct: u8) -> u8 {
    let cur = i16::from(base_oct + (cur_root % 12));
    let mut nxt = i16::from(base_oct + (next_root % 12));
    if nxt - cur > 6 {
        nxt -= 12;
    } else if cur - nxt > 6 {
        nxt += 12;
    }
    let appr = if nxt > cur {
        nxt - 1
    } else if nxt < cur {
        nxt + 1
    } else {
        cur + 7
    };
    let lo = i16::from(base_oct.saturating_sub(2));
    let hi = i16::from(base_oct.saturating_add(15));
    appr.clamp(lo, hi) as u8
}

/// Dynamic velocity arc across 4-bar phrases (builds gently on phrase 2+, resolves on cadence).
pub(crate) const fn phrase_lift(phrase_idx: u32, pos: PhrasePos) -> i16 {
    match pos {
        PhrasePos::FinalCadence => -4,
        PhrasePos::PhraseStart if phrase_idx >= 1 => 6,
        PhrasePos::Inner if phrase_idx >= 1 => 4,
        PhrasePos::PhraseEnd => 2,
        PhrasePos::PhraseStart | PhrasePos::Inner => 0,
    }
}

/// Build a chord voicing up to 4 voices, preserving color tones (3rd, 7th, 9th) on 5-note chords.
pub(crate) fn chord_voicing(
    slot: &ChordSlot,
    base_lo: u8,
    inversion: usize,
    spread: VoicingSpread,
) -> Vec<u8> {
    let raw_pcs = slot.chord.pitch_classes();
    let pcs: Vec<u8> = match slot.chord.quality {
        // Drop the 5th first on 5-note 9th chords so 3rd, 7th, and 9th always ring cleanly.
        ChordQuality::Major9 | ChordQuality::Minor9 if raw_pcs.len() >= 5 => {
            vec![raw_pcs[0], raw_pcs[1], raw_pcs[2], raw_pcs[4]]
        }
        _ => raw_pcs.into_iter().take(4).collect(),
    };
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
    if spread == VoicingSpread::Open && notes.len() >= 3 && notes[1] + 12 <= 79 {
        notes[1] += 12;
        notes.sort_unstable();
    }
    notes
}

pub(crate) fn clamped_vel(base: i16, seed: u64, spread: u64, lo: i16, hi: i16) -> u8 {
    let half = (spread / 2) as i16;
    let jitter = ((seed % spread.max(1)) as i16) - half;
    (base + jitter).clamp(lo, hi) as u8
}

fn push_event(
    ev: &mut Vec<TrackEvent>,
    slot: &ChordSlot,
    bar_ticks: u64,
    pitch: u8,
    off: u64,
    dur: u64,
    velocity: u8,
) {
    if off < bar_ticks && dur > 0 {
        ev.push(TrackEvent {
            bar_index: slot.bar_index,
            pitch,
            onset_tick: slot.onset_tick + off,
            duration_tick: dur.min(bar_ticks - off),
            velocity,
        });
    }
}

/// Piano: style-specific voicings (`PianoBallad`, `JazzLounge`, `Cinematic`, plus 4 pop variants)
/// with bass-awareness, phrase lift dynamics, approach notes, and `OpenTail` answering motifs.
fn render_piano_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    let slot = ctx.slot;
    let bar_ticks = ctx.meter.bar_ticks();
    let variant = (ctx.phrase_seed % 4) as usize;
    let inv = ((ctx.phrase_seed / 4) % 3) as usize;
    let spread = if matches!(ctx.style, Style::PianoBallad | Style::Cinematic) {
        VoicingSpread::Open
    } else {
        VoicingSpread::Close
    };
    let voicing = chord_voicing(slot, 48, inv, spread);
    let root_bass = 36 + slot.chord.root_pc;
    let pcs = slot.chord.pitch_classes();
    let fifth_interval = pcs.get(2).map_or(7, |&p| (p + 12 - pcs[0]) % 12);
    let fifth_bass = root_bass + fifth_interval;
    let lift = phrase_lift(ctx.phrase_idx, ctx.phrase_pos);
    let vel = |b: i16| clamped_vel(b + lift, ctx.bar_seed, 7, 40, 108);
    let mut ev = Vec::new();

    // Final cadence: warm rolled studio chord with sustained bass
    if ctx.phrase_pos == PhrasePos::FinalCadence {
        if ctx.bass_presence == BassPresence::Absent || ctx.style == Style::Cinematic {
            push_event(&mut ev, slot, bar_ticks, root_bass, 0, bar_ticks, vel(72));
            if ctx.phrase_idx >= 1 && ctx.style == Style::Cinematic {
                push_event(
                    &mut ev,
                    slot,
                    bar_ticks,
                    root_bass + 12,
                    0,
                    bar_ticks,
                    vel(60),
                );
            }
        }
        let roll_step = if ctx.style == Style::Cinematic {
            100u64
        } else {
            85u64
        };
        for (i, &p) in voicing.iter().take(4).enumerate() {
            let off = (i as u64) * roll_step;
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                p,
                off,
                bar_ticks.saturating_sub(off),
                vel(if i == 0 { 66 } else { 58 }),
            );
        }
        return ev;
    }

    // Style-specific Piano: JazzLounge syncopated comping
    if ctx.style == Style::JazzLounge {
        let j_voicing = chord_voicing(slot, 55, inv, VoicingSpread::Close);
        if ctx.bass_presence == BassPresence::Absent {
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                root_bass,
                0,
                bar_ticks.min(960),
                vel(68),
            );
        }
        let hits: &[(u64, u64)] = match (ctx.meter, ctx.phrase_pos, ctx.density, variant % 2) {
            (Meter::FourFour, PhrasePos::PhraseEnd, _, _) => &[(0, 480), (720, 360), (1440, 360)],
            (Meter::FourFour, _, ArrangeDensity::Sparse, _) => &[(0, 720), (1200, 360)],
            (Meter::FourFour, _, ArrangeDensity::Full, 0) => {
                &[(0, 360), (720, 240), (1200, 360), (1680, 240)]
            }
            (Meter::FourFour, _, ArrangeDensity::Full, _) => {
                &[(240, 240), (720, 360), (1200, 240), (1680, 240)]
            }
            (Meter::FourFour, _, ArrangeDensity::Balanced, 0) => {
                &[(0, 360), (720, 240), (1680, 240)]
            }
            (Meter::FourFour, _, ArrangeDensity::Balanced, _) => &[(0, 480), (1200, 360)],
            (Meter::ThreeFour, _, ArrangeDensity::Sparse, _) => &[(0, 720)],
            (Meter::ThreeFour, _, ArrangeDensity::Full, _) => &[(0, 360), (720, 240), (1200, 240)],
            (Meter::ThreeFour, _, _, _) => &[(0, 480), (720, 360)],
        };
        for &(off, dur) in hits {
            for (vi, &p) in j_voicing.iter().take(4).enumerate() {
                push_event(
                    &mut ev,
                    slot,
                    bar_ticks,
                    p,
                    off,
                    dur,
                    vel(if off == 0 { 68 } else { 58 + (vi as i16) * 2 }),
                );
            }
        }
        return ev;
    }

    // Style-specific Piano: Cinematic wide rising swells
    if ctx.style == Style::Cinematic {
        push_event(&mut ev, slot, bar_ticks, root_bass, 0, bar_ticks, vel(76));
        if ctx.density != ArrangeDensity::Sparse {
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                root_bass + 12,
                0,
                bar_ticks.min(960),
                vel(64),
            );
        }
        if ctx.density == ArrangeDensity::Sparse {
            for (i, &p) in voicing.iter().take(3).enumerate() {
                push_event(
                    &mut ev,
                    slot,
                    bar_ticks,
                    p,
                    (i as u64) * 120,
                    bar_ticks,
                    vel(60),
                );
            }
            return ev;
        }
        let step_dur = if ctx.density == ArrangeDensity::Full {
            240u64
        } else {
            480u64
        };
        let mut idx = 0usize;
        while (idx as u64) * step_dur < bar_ticks {
            let off = (idx as u64) * step_dur;
            let p = voicing[idx % voicing.len()];
            let p_out = if idx >= voicing.len() && p + 12 <= 79 {
                p + 12
            } else {
                p
            };
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                p_out,
                off,
                (step_dur * 2).min(bar_ticks - off),
                vel(if idx == 0 {
                    68
                } else {
                    58 + (idx as i16 % 3) * 3
                }),
            );
            idx += 1;
        }
        return ev;
    }

    // Left-hand foundation (fuller 1-5-8-10 ballad arpeggio when no Bass track is present)
    push_event(
        &mut ev,
        slot,
        bar_ticks,
        root_bass,
        0,
        bar_ticks.min(960),
        vel(74),
    );
    if ctx.style == Style::PianoBallad
        && ctx.bass_presence == BassPresence::Absent
        && ctx.density != ArrangeDensity::Sparse
        && bar_ticks >= 1440
    {
        let third_interval = pcs.get(1).map_or(4, |&p| (p + 12 - pcs[0]) % 12);
        let tenth = (root_bass + 12 + third_interval).min(64);
        push_event(&mut ev, slot, bar_ticks, fifth_bass, 480, 480, vel(60));
        push_event(&mut ev, slot, bar_ticks, root_bass + 12, 960, 480, vel(63));
        if ctx.density == ArrangeDensity::Full && bar_ticks >= 1920 {
            push_event(&mut ev, slot, bar_ticks, tenth, 1440, 480, vel(58));
        }
    } else if ctx.density == ArrangeDensity::Full
        || (ctx.density == ArrangeDensity::Balanced && variant >= 2)
    {
        let lh_off = match ctx.meter {
            Meter::FourFour if variant == 3 => 720u64,
            Meter::FourFour => 960u64,
            Meter::ThreeFour => 480u64,
        };
        let lh_pitch = if ctx.phrase_pos == PhrasePos::PhraseEnd {
            ctx.next_chord.map_or(fifth_bass, |n| {
                approach_pitch(slot.chord.root_pc, n.root_pc, 36)
            })
        } else if variant == 2 {
            root_bass + 12
        } else {
            fifth_bass
        };
        push_event(
            &mut ev,
            slot,
            bar_ticks,
            lh_pitch,
            lh_off,
            bar_ticks.saturating_sub(lh_off).min(960),
            vel(62),
        );
    }

    // Phrase end or Sparse: distinct rolled/spread voicing variants
    if ctx.phrase_pos == PhrasePos::PhraseEnd || ctx.density == ArrangeDensity::Sparse {
        let roll_step = match variant {
            0 => 120u64,
            1 => 60u64,
            2 => 0u64,
            _ => 180u64,
        };
        for (i, &p) in voicing.iter().take(4).enumerate() {
            let off = (i as u64) * roll_step;
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                p,
                off,
                bar_ticks.saturating_sub(off).min(1440),
                vel(if i == 0 { 66 } else { 60 }),
            );
        }
        // Subtle 2-note answering motif during vocal breath on PhraseEnd
        if ctx.activity == MelodyActivity::OpenTail
            && ctx.density != ArrangeDensity::Sparse
            && bar_ticks >= 1680
        {
            if let (Some(&top), Some(&prev_top)) =
                (voicing.last(), voicing.get(voicing.len().saturating_sub(2)))
            {
                let ans_hi = if top + 12 <= 79 { top + 12 } else { top };
                push_event(&mut ev, slot, bar_ticks, prev_top, 1200, 240, vel(56));
                push_event(&mut ev, slot, bar_ticks, ans_hi, 1440, 360, vel(60));
            }
        }
        return ev;
    }

    // Variant 2: Warm rhythmic block-chord comping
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
                push_event(
                    &mut ev,
                    slot,
                    bar_ticks,
                    p,
                    off,
                    dur,
                    vel(if off == 0 { 68 } else { 57 + (vi as i16) * 2 }),
                );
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
            for (vi, &p) in voicing.iter().take(3).enumerate() {
                if vi == 0 || vi == top_idx % voicing.len().min(3) {
                    push_event(
                        &mut ev,
                        slot,
                        bar_ticks,
                        p,
                        off,
                        dur,
                        vel(if off == 0 { 70 } else { 60 }),
                    );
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
        let off = (idx as u64) * step_dur;
        if off + step_dur <= bar_ticks {
            let d = if ctx.density == ArrangeDensity::Full {
                step_dur * 2
            } else {
                step_dur
            };
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                p,
                off,
                d,
                vel(if idx == 0 { 72 } else { 58 }),
            );
        }
    }
    if ctx.activity == MelodyActivity::OpenTail
        && ctx.density != ArrangeDensity::Sparse
        && bar_ticks >= 1680
    {
        if let Some(&top) = voicing.last() {
            let ans = if top + 12 <= 79 { top + 12 } else { top };
            push_event(&mut ev, slot, bar_ticks, ans, 1440, 360, vel(56));
        }
    }
    ev
}

/// Keyboard (Rhodes EP / FM EP / Warm Organ): style-specific grooves (`CityPop`, `LofiChill`,
/// `JazzLounge`, plus 4 LightPop variants) with micro-rolled EP warmth.
fn render_keyboard_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    let slot = ctx.slot;
    let bar_ticks = ctx.meter.bar_ticks();
    let variant = (ctx.phrase_seed % 4) as usize;
    let inv = ((ctx.phrase_seed / 4) % 3) as usize;
    let voicing = chord_voicing(slot, 54, inv, VoicingSpread::Close);
    let lift = phrase_lift(ctx.phrase_idx, ctx.phrase_pos);
    let vel = |b: i16| clamped_vel(b + lift, ctx.bar_seed, 7, 44, 106);
    let is_organ = ctx.timbre == TrackTimbre::WarmOrgan;
    let is_rhodes = ctx.timbre == TrackTimbre::RhodesEp;
    let mut ev = Vec::new();

    if ctx.phrase_pos == PhrasePos::FinalCadence {
        let roll = if is_rhodes || ctx.style == Style::LofiChill {
            32u64
        } else {
            0u64
        };
        for (i, &p) in voicing.iter().enumerate() {
            let off = (i as u64) * roll;
            push_event(&mut ev, slot, bar_ticks, p, off, bar_ticks, vel(66));
        }
        return ev;
    }

    // Style-specific Keyboard: CityPop groovy 16th-syncopated FM EP stabs
    if ctx.style == Style::CityPop {
        let hits: &[(u64, u64)] = match (ctx.meter, ctx.density) {
            (Meter::FourFour, ArrangeDensity::Sparse) => &[(0, 480), (960, 480)],
            (Meter::FourFour, ArrangeDensity::Balanced) => {
                &[(0, 240), (360, 240), (720, 240), (1200, 360)]
            }
            (Meter::FourFour, ArrangeDensity::Full) => &[
                (0, 240),
                (360, 180),
                (720, 240),
                (1080, 180),
                (1320, 180),
                (1680, 240),
            ],
            (Meter::ThreeFour, ArrangeDensity::Sparse) => &[(0, 480)],
            (Meter::ThreeFour, ArrangeDensity::Balanced) => &[(0, 240), (360, 240), (960, 360)],
            (Meter::ThreeFour, ArrangeDensity::Full) => {
                &[(0, 240), (360, 180), (720, 240), (1080, 240)]
            }
        };
        for &(off, dur) in hits {
            for &p in &voicing {
                push_event(
                    &mut ev,
                    slot,
                    bar_ticks,
                    p,
                    off,
                    dur,
                    vel(if off == 0 { 74 } else { 64 }),
                );
            }
        }
        if ctx.activity == MelodyActivity::OpenTail
            && ctx.density != ArrangeDensity::Sparse
            && bar_ticks >= 1680
            && voicing.len() >= 2
        {
            for &p in voicing.iter().rev().take(2) {
                push_event(&mut ev, slot, bar_ticks, p, 1440, 240, vel(62));
            }
        }
        return ev;
    }

    // Style-specific Keyboard: LofiChill micro-rolled warm Rhodes chords
    if ctx.style == Style::LofiChill {
        let chord_hits: &[(u64, u64)] = match ctx.density {
            ArrangeDensity::Sparse => &[(0, 1440)],
            ArrangeDensity::Balanced => &[(0, 960), (960, 720)],
            ArrangeDensity::Full => &[(0, 720), (840, 480), (1440, 420)],
        };
        for &(off, dur) in chord_hits {
            for (i, &p) in voicing.iter().enumerate() {
                let roll = (i as u64) * 32;
                push_event(
                    &mut ev,
                    slot,
                    bar_ticks,
                    p,
                    off + roll,
                    dur,
                    vel(if off == 0 { 68 } else { 58 }),
                );
            }
        }
        return ev;
    }

    // Style-specific Keyboard: JazzLounge mellow offbeat Rhodes pads
    if ctx.style == Style::JazzLounge {
        let hits: &[(u64, u64)] = match ctx.density {
            ArrangeDensity::Sparse => &[(0, 1200)],
            ArrangeDensity::Balanced => &[(240, 600), (1200, 480)],
            ArrangeDensity::Full => &[(0, 480), (720, 360), (1200, 480)],
        };
        for &(off, dur) in hits {
            for (i, &p) in voicing.iter().take(4).enumerate() {
                let roll = (i as u64) * 20;
                push_event(&mut ev, slot, bar_ticks, p, off + roll, dur, vel(58));
            }
        }
        return ev;
    }

    // Default / LightPop: 4 distinct comping grooves with Sparse < Balanced < Full density
    let hits: &[(u64, u64)] = match (ctx.meter, ctx.phrase_pos, ctx.density, variant) {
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

        (Meter::FourFour, _, ArrangeDensity::Sparse, 0) => &[(0, 960), (960, 480)],
        (Meter::FourFour, _, ArrangeDensity::Sparse, 1) => &[(0, 720), (1200, 480)],
        (Meter::FourFour, _, ArrangeDensity::Sparse, 2) => &[(0, 1440)],
        (Meter::FourFour, _, ArrangeDensity::Sparse, _) => &[(240, 720), (1200, 480)],

        (Meter::FourFour, _, ArrangeDensity::Balanced, 0) => &[(0, 360), (720, 240), (1200, 480)],
        (Meter::FourFour, _, ArrangeDensity::Balanced, 1) => {
            &[(0, 480), (480, 240), (960, 480), (1440, 240)]
        }
        (Meter::FourFour, _, ArrangeDensity::Balanced, 2) => &[(0, 720), (960, 360), (1440, 360)],
        (Meter::FourFour, _, ArrangeDensity::Balanced, _) => {
            &[(240, 240), (720, 240), (1200, 240), (1680, 240)]
        }

        (Meter::FourFour, _, ArrangeDensity::Full, 0) => {
            &[(0, 360), (480, 240), (720, 240), (1200, 360), (1680, 240)]
        }
        (Meter::FourFour, _, ArrangeDensity::Full, 1) => &[
            (0, 240),
            (480, 240),
            (720, 240),
            (960, 360),
            (1440, 240),
            (1680, 240),
        ],
        (Meter::FourFour, _, ArrangeDensity::Full, 2) => {
            &[(0, 480), (480, 240), (960, 240), (1200, 240), (1440, 480)]
        }
        (Meter::FourFour, _, ArrangeDensity::Full, _) => &[
            (0, 240),
            (240, 240),
            (720, 240),
            (960, 240),
            (1200, 240),
            (1680, 240),
        ],

        (Meter::ThreeFour, _, ArrangeDensity::Sparse, 0 | 2) => &[(0, 960)],
        (Meter::ThreeFour, _, ArrangeDensity::Sparse, _) => &[(0, 480), (960, 480)],
        (Meter::ThreeFour, _, ArrangeDensity::Balanced, 0 | 1) => &[(0, 360), (720, 480)],
        (Meter::ThreeFour, _, ArrangeDensity::Balanced, _) => &[(0, 480), (480, 360), (960, 360)],
        (Meter::ThreeFour, _, ArrangeDensity::Full, 0 | 2) => &[(0, 360), (480, 360), (960, 360)],
        (Meter::ThreeFour, _, ArrangeDensity::Full, _) => {
            &[(0, 240), (480, 240), (720, 240), (960, 240), (1200, 240)]
        }
    };

    for &(off, dur) in hits {
        let base_dur = if is_organ { dur + 120 } else { dur };
        let roll = if is_rhodes && off == 0 { 16u64 } else { 0u64 };
        for (i, &p) in voicing.iter().enumerate() {
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                p,
                off + (i as u64) * roll,
                base_dur,
                vel(if off == 0 { 74 } else { 66 }),
            );
        }
    }
    ev
}

/// Guitar: funky CityPop 16th staccato chops, Lofi nylon fingerstyle, and Travis-picking / strum.
fn render_guitar_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    let slot = ctx.slot;
    let bar_ticks = ctx.meter.bar_ticks();
    let beat = TICKS_PER_QUARTER;
    let variant = (ctx.phrase_seed % 4) as usize;
    let lift = phrase_lift(ctx.phrase_idx, ctx.phrase_pos);
    let mut voices: Vec<u8> = slot
        .chord
        .pitch_classes()
        .into_iter()
        .map(|pc| 50 + ((pc + 10) % 12))
        .collect();
    voices.sort_unstable();
    let top = voices.len().saturating_sub(1);
    let mid = 1.min(top);
    let vel = |b: i16| clamped_vel(b + lift, ctx.bar_seed, 5, 42, 98);

    // Final cadence: gentle rolled chord
    if ctx.phrase_pos == PhrasePos::FinalCadence {
        let mut ev = Vec::new();
        for (i, &p) in voices.iter().enumerate() {
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                p,
                (i as u64) * 28,
                bar_ticks,
                vel(64),
            );
        }
        return ev;
    }

    // CityPop / CleanElectric funky offbeat 16th chops
    if ctx.style == Style::CityPop
        || (ctx.timbre == TrackTimbre::CleanElectric && ctx.style == Style::LightPop)
    {
        let chops: &[(u64, u64, StrumDir)] = match (ctx.meter, ctx.density) {
            (Meter::FourFour, ArrangeDensity::Sparse) => {
                &[(480, 120, StrumDir::Down), (1440, 120, StrumDir::Up)]
            }
            (Meter::FourFour, ArrangeDensity::Balanced) => &[
                (240, 110, StrumDir::Up),
                (480, 130, StrumDir::Down),
                (1080, 110, StrumDir::Up),
                (1440, 130, StrumDir::Down),
            ],
            (Meter::FourFour, ArrangeDensity::Full) => &[
                (240, 100, StrumDir::Up),
                (480, 120, StrumDir::Down),
                (720, 100, StrumDir::Up),
                (1080, 100, StrumDir::Up),
                (1440, 120, StrumDir::Down),
                (1680, 100, StrumDir::Up),
            ],
            (Meter::ThreeFour, ArrangeDensity::Sparse) => &[(480, 120, StrumDir::Down)],
            (Meter::ThreeFour, ArrangeDensity::Balanced) => {
                &[(480, 120, StrumDir::Down), (960, 110, StrumDir::Up)]
            }
            (Meter::ThreeFour, ArrangeDensity::Full) => &[
                (240, 100, StrumDir::Up),
                (480, 120, StrumDir::Down),
                (960, 120, StrumDir::Down),
                (1200, 100, StrumDir::Up),
            ],
        };
        let mut ev = Vec::new();
        for &(off, dur, dir) in chops {
            let n = voices.len().min(3);
            for i in 0..n {
                let p = match dir {
                    StrumDir::Down => voices[voices.len().saturating_sub(n) + i],
                    StrumDir::Up => voices[voices.len().saturating_sub(1 + i)],
                };
                push_event(
                    &mut ev,
                    slot,
                    bar_ticks,
                    p,
                    off + (i as u64) * 10,
                    dur,
                    vel(if dir == StrumDir::Down { 66 } else { 54 }),
                );
            }
        }
        return ev;
    }

    // LofiChill / Nylon classical gentle rolled fingerstyle dyads
    if ctx.style == Style::LofiChill || ctx.timbre == TrackTimbre::NylonGuitar {
        let mut ev = Vec::new();
        let bass_p = voices[0].saturating_sub(12).max(40);
        push_event(
            &mut ev,
            slot,
            bar_ticks,
            bass_p,
            0,
            bar_ticks.min(960),
            vel(62),
        );
        let hits: &[(u64, u64)] = match ctx.density {
            ArrangeDensity::Sparse => &[(0, 960)],
            ArrangeDensity::Balanced => &[(240, 480), (960, 480), (1440, 360)],
            ArrangeDensity::Full => &[(240, 360), (480, 360), (960, 480), (1200, 240), (1440, 360)],
        };
        for &(off, dur) in hits {
            push_event(&mut ev, slot, bar_ticks, voices[mid], off, dur, vel(56));
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                voices[top],
                off + 24,
                dur,
                vel(52),
            );
        }
        return ev;
    }

    // Variant 2: Rhythmic acoustic strumming (down/up roll with accented backbeats)
    if variant == 2 && ctx.density != ArrangeDensity::Sparse {
        let strums: &[(u64, u64, StrumDir)] = match (ctx.meter, ctx.phrase_pos, ctx.density) {
            (Meter::FourFour, PhrasePos::PhraseEnd, _) => {
                &[(0, 960, StrumDir::Down), (960, 720, StrumDir::Down)]
            }
            (Meter::FourFour, _, ArrangeDensity::Full) => &[
                (0, 480, StrumDir::Down),
                (480, 240, StrumDir::Down),
                (720, 240, StrumDir::Up),
                (1200, 240, StrumDir::Up),
                (1440, 240, StrumDir::Down),
                (1680, 240, StrumDir::Up),
            ],
            (Meter::FourFour, _, _) => &[
                (0, 480, StrumDir::Down),
                (720, 240, StrumDir::Up),
                (960, 480, StrumDir::Down),
                (1440, 360, StrumDir::Up),
            ],
            (Meter::ThreeFour, PhrasePos::PhraseEnd, _) => &[(0, 960, StrumDir::Down)],
            (Meter::ThreeFour, _, ArrangeDensity::Full) => &[
                (0, 480, StrumDir::Down),
                (480, 240, StrumDir::Down),
                (720, 240, StrumDir::Up),
                (960, 480, StrumDir::Down),
            ],
            (Meter::ThreeFour, _, _) => &[
                (0, 480, StrumDir::Down),
                (480, 480, StrumDir::Up),
                (960, 480, StrumDir::Down),
            ],
        };
        let mut events = Vec::new();
        for &(off, dur, dir) in strums {
            let n = voices.len();
            let accent: i16 = if off == 480 || off == 1440 { 6 } else { 0 };
            for i in 0..n {
                let pitch = match dir {
                    StrumDir::Down => voices[i],
                    StrumDir::Up => voices[n - 1 - i],
                };
                let roll = (i as u64) * 18;
                push_event(
                    &mut events,
                    slot,
                    bar_ticks,
                    pitch,
                    off + roll,
                    dur,
                    vel(if dir == StrumDir::Down {
                        67 + accent
                    } else {
                        55
                    }),
                );
            }
        }
        return events;
    }

    // Authentic alternating-bass Travis picking / syncopated fingerpicking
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

    let mut events = Vec::with_capacity(pattern.len() + 1);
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
        // Alternating thumb bass on beat 3 (step 4)
        let pitch = if step == 4 && vi == 0 && voices.len() >= 3 {
            voices[2].saturating_sub(12).max(40)
        } else {
            voices[vi.min(top)]
        };
        push_event(
            &mut events,
            slot,
            bar_ticks,
            pitch,
            off,
            space.min(beat * 3 / 2) * 7 / 8,
            vel(if idx == 0 { 67 } else { 58 }),
        );
    }
    if ctx.activity == MelodyActivity::OpenTail
        && ctx.density != ArrangeDensity::Sparse
        && bar_ticks >= 1680
    {
        push_event(
            &mut events,
            slot,
            bar_ticks,
            voices[top],
            1680,
            220,
            vel(54),
        );
    }
    events
}

/// Strings: true 3-layer orchestral writing (`Cinematic`/`WarmStrings`), chamber pizzicato,
/// and smooth voice-led swells.
fn render_strings_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    let slot = ctx.slot;
    let bar_ticks = ctx.meter.bar_ticks();
    let variant = (ctx.phrase_seed % 4) as usize;
    let pcs = slot.chord.pitch_classes();
    let lift = phrase_lift(ctx.phrase_idx, ctx.phrase_pos);
    let vel = |b: i16| clamped_vel(b + lift, ctx.bar_seed, 5, 36, 94);
    let base_vel = match ctx.density {
        ArrangeDensity::Sparse => 48,
        ArrangeDensity::Balanced => 58,
        ArrangeDensity::Full => 66,
    };
    let mut ev = Vec::new();

    if ctx.phrase_pos == PhrasePos::FinalCadence && ctx.timbre != TrackTimbre::PizzicatoStrings {
        let voicing = chord_voicing(slot, 55, 0, VoicingSpread::Open);
        push_event(
            &mut ev,
            slot,
            bar_ticks,
            48 + slot.chord.root_pc,
            0,
            bar_ticks,
            vel(base_vel),
        );
        for &p in voicing.iter().take(3) {
            push_event(&mut ev, slot, bar_ticks, p, 0, bar_ticks, vel(base_vel - 2));
        }
        return ev;
    }

    // Pizzicato chamber counterpoint
    if ctx.timbre == TrackTimbre::PizzicatoStrings
        || (variant == 3
            && ctx.density != ArrangeDensity::Sparse
            && ctx.timbre != TrackTimbre::SlowStrings)
    {
        let voicing = chord_voicing(slot, 55, variant, VoicingSpread::Close);
        let beat = TICKS_PER_QUARTER;
        let beats = bar_ticks / beat;
        for b in 0..beats {
            let off = b * beat;
            let pitch = if b == 0 {
                48 + slot.chord.root_pc
            } else {
                voicing[(b as usize) % voicing.len()]
            };
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                pitch,
                off,
                200,
                vel(if b == 0 { base_vel + 8 } else { base_vel }),
            );
            if ctx.density == ArrangeDensity::Full && b % 2 == 1 {
                let hi_p = voicing[((b as usize) + 1) % voicing.len()];
                push_event(
                    &mut ev,
                    slot,
                    bar_ticks,
                    hi_p,
                    off + 240,
                    180,
                    vel(base_vel - 4),
                );
            }
        }
        if ctx.phrase_pos == PhrasePos::PhraseEnd && bar_ticks >= 1920 {
            if let Some(&top) = voicing.last() {
                push_event(&mut ev, slot, bar_ticks, top, 1680, 180, vel(base_vel + 2));
            }
        }
        return ev;
    }

    // True 3-layer orchestral writing for Cinematic & WarmStrings
    if matches!(ctx.style, Style::Cinematic | Style::WarmStrings) && bar_ticks >= 960 {
        let half = bar_ticks / 2;
        let root_cello = 48 + slot.chord.root_pc;
        let third_pc = pcs.get(1).copied().unwrap_or(slot.chord.root_pc);
        let fifth_pc = pcs.get(2).copied().unwrap_or(third_pc);
        let color_pc = pcs.get(3).copied().unwrap_or(fifth_pc);

        // Layer 1: Cello root anchor (stepping to fifth/approach at PhraseEnd)
        if ctx.phrase_pos == PhrasePos::PhraseEnd && ctx.density != ArrangeDensity::Sparse {
            let end_p = ctx.next_chord.map_or(root_cello, |n| {
                approach_pitch(slot.chord.root_pc, n.root_pc, 48)
            });
            push_event(&mut ev, slot, bar_ticks, root_cello, 0, half, vel(base_vel));
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                end_p,
                half,
                bar_ticks - half,
                vel(base_vel + 2),
            );
        } else {
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                root_cello,
                0,
                bar_ticks,
                vel(base_vel - 2),
            );
        }

        // Layer 2: Warm middle viola chord voice
        push_event(
            &mut ev,
            slot,
            bar_ticks,
            55 + ((fifth_pc + 5) % 12),
            0,
            bar_ticks,
            vel(base_vel - 4),
        );

        // Layer 3: Moving upper violin counter-line (octave lift on phrase 2+)
        if ctx.density != ArrangeDensity::Sparse {
            let v_lo = 60 + third_pc;
            let v_hi = 60 + color_pc;
            push_event(&mut ev, slot, bar_ticks, v_lo, 0, half, vel(base_vel + 2));
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                v_hi,
                half,
                bar_ticks - half,
                vel(base_vel + 5),
            );
            if ctx.phrase_idx >= 1 && ctx.density == ArrangeDensity::Full && v_hi + 12 <= 81 {
                push_event(
                    &mut ev,
                    slot,
                    bar_ticks,
                    v_hi + 12,
                    half,
                    bar_ticks - half,
                    vel(base_vel),
                );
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
            push_event(&mut ev, slot, bar_ticks, p1, 0, half, vel(base_vel));
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                p2,
                half,
                bar_ticks - half,
                vel(base_vel + 4),
            );
        }
        return ev;
    }

    // Variant 2: Cello root anchor + upper moving voice
    if variant == 2 && bar_ticks >= 960 {
        let root_cello = 48 + slot.chord.root_pc;
        push_event(
            &mut ev,
            slot,
            bar_ticks,
            root_cello,
            0,
            bar_ticks,
            vel(base_vel - 2),
        );
        let third_pc = pcs.get(1).copied().unwrap_or(slot.chord.root_pc);
        let fifth_pc = pcs.get(2).copied().unwrap_or(third_pc);
        let half = bar_ticks / 2;
        push_event(
            &mut ev,
            slot,
            bar_ticks,
            60 + (third_pc % 12),
            0,
            half,
            vel(base_vel + 2),
        );
        push_event(
            &mut ev,
            slot,
            bar_ticks,
            60 + (fifth_pc % 12),
            half,
            bar_ticks - half,
            vel(base_vel),
        );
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
        push_event(&mut ev, slot, bar_ticks, pitch, 0, bar_ticks, vel(base_vel));
    }
    if ctx.density == ArrangeDensity::Full {
        if let Some(&root_pc) = pcs.first() {
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                48 + root_pc,
                0,
                bar_ticks,
                vel(base_vel - 6),
            );
        }
    }
    ev
}
