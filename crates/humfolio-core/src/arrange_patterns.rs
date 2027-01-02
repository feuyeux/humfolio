#![forbid(unsafe_code)]

//! Variation-driven, style-aware, phrase-dynamic bar pattern renderers for all 8 backing roles
//! (`Piano`, `Keyboard`, `Guitar`, `Strings`, `Pad`, `Pluck`, `Bass`, `Drums`).

use crate::arrange_rhythm::{render_bass_bar, render_drums_bar, render_pad_bar, render_pluck_bar};
use crate::{
    ArrangeDensity, ChordQuality, ChordSlot, ChordSymbol, Meter, ScoreNote, Style, TrackEvent,
    TrackRole, TrackTimbre, TICKS_PER_QUARTER,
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

/// Melody features extracted for one chord slot so every backing role reacts to the
/// singer's actual contour, peak, breath windows, and intensity instead of a fixed loop.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MelodyShape {
    pub contour: i8,
    pub peak_off: u64,
    pub gap_off: u64,
    pub gap_len: u64,
    pub energy: i16,
    pub climax: bool,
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
    pub next_chord: Option<ChordSymbol>,
    pub shape: MelodyShape,
    pub notes: &'a [ScoreNote],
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
/// Inversions of 7th chords are cleaned so the 7th never sits a semitone below the root in
/// close position (e.g. Maj7 E-G-B-C becomes B3-E4-G4-C5 instead of a muddy B/C cluster).
pub(crate) fn chord_voicing(
    slot: &ChordSlot,
    base_lo: u8,
    inversion: usize,
    spread: VoicingSpread,
) -> Vec<u8> {
    let raw_pcs = slot.chord.pitch_classes();
    let pcs: Vec<u8> = match slot.chord.quality {
        ChordQuality::Major9 | ChordQuality::Minor9 if raw_pcs.len() >= 5 => {
            vec![raw_pcs[0], raw_pcs[1], raw_pcs[2], raw_pcs[4]]
        }
        _ => raw_pcs.into_iter().take(4).collect(),
    };
    let base_pc = base_lo % 12;
    let mut notes: Vec<u8> = pcs
        .iter()
        .enumerate()
        .map(|(i, &pc)| {
            let p = base_lo + ((pc + 12 - base_pc) % 12);
            if i > 0 && p < base_lo + 4 {
                p + 12
            } else {
                p
            }
        })
        .collect();
    notes.sort_unstable();
    notes.dedup();
    let n = notes.len();
    if n > 1 {
        let rot = inversion % n;
        for note in notes.iter_mut().take(rot) {
            if *note + 12 <= 81 {
                *note += 12;
            }
        }
        notes.sort_unstable();
    }
    if spread == VoicingSpread::Open && notes.len() >= 3 {
        let mid = notes[1];
        if mid + 12 <= 79 && !notes.contains(&(mid + 12)) {
            notes[1] = mid + 12;
            notes.sort_unstable();
        }
    }
    clean_semitone_clusters(notes, base_lo.saturating_sub(12).max(36))
}

fn clean_semitone_clusters(mut notes: Vec<u8>, floor: u8) -> Vec<u8> {
    notes.sort_unstable();
    notes.dedup();
    while notes.len() >= 2 {
        let found = (0..notes.len() - 1).find(|&i| notes[i + 1] - notes[i] <= 1);
        let Some(i) = found else { break };
        let lower_oct = notes[i].saturating_sub(12);
        if lower_oct >= floor && !notes.contains(&lower_oct) {
            notes[i] = lower_oct;
            notes.sort_unstable();
        } else if notes.len() > 3 {
            notes.remove(i);
        } else {
            break;
        }
    }
    notes
}

pub(crate) fn clamped_vel(base: i16, seed: u64, spread: u64, lo: i16, hi: i16) -> u8 {
    let half = (spread / 2) as i16;
    let jitter = ((seed % spread.max(1)) as i16) - half;
    (base + jitter).clamp(lo, hi) as u8
}

/// True when `[off, off + dur)` (relative to slot onset) overlaps any sung note.
pub(crate) fn overlaps_vocal(ctx: &BarRenderCtx<'_>, off: u64, dur: u64) -> bool {
    let span = ctx.slot.duration_tick;
    if off >= span {
        return true;
    }
    let start = ctx.slot.onset_tick + off;
    let end = (start + dur).min(ctx.slot.onset_tick + span);
    for n in ctx.notes {
        let n_end = n.onset_tick + n.duration_tick;
        if n_end <= start {
            continue;
        }
        if n.onset_tick >= end {
            break;
        }
        return true;
    }
    false
}

/// Push a short call-and-response motif strictly inside the singer's real breath window.
/// Clears short block-chord hits inside the window so the answer sings over a sustained bed.
/// Uses only chord voicing pitches so Keyboard / Guitar / Pluck stay 100% chordal.
pub(crate) fn push_gap_answer(
    ev: &mut Vec<TrackEvent>,
    ctx: &BarRenderCtx<'_>,
    voicing: &[u8],
    base_vel: i16,
    max_notes: usize,
) {
    let span = ctx.slot.duration_tick.min(ctx.meter.bar_ticks());
    let g0 = ctx.shape.gap_off.min(span);
    let g1 = (ctx.shape.gap_off + ctx.shape.gap_len).min(span);
    answer_in_window(
        ev,
        ctx,
        voicing,
        base_vel,
        max_notes,
        (g0, g1),
        AnswerMode::Contour,
    );
}

/// After the singer's last sustained note, play a short resolving cadence tag into the remaining
/// tail of the bar so the final phrase lands with musical closure instead of dropping out.
pub(crate) fn push_cadence_tail_answer(
    ev: &mut Vec<TrackEvent>,
    ctx: &BarRenderCtx<'_>,
    voicing: &[u8],
    base_vel: i16,
) {
    if voicing.is_empty() {
        return;
    }
    let span = ctx.slot.duration_tick.min(ctx.meter.bar_ticks());
    let v_end = ctx.notes.iter().fold(0u64, |acc, n| {
        let ns = n.onset_tick.saturating_sub(ctx.slot.onset_tick).min(span);
        let ne = (n.onset_tick + n.duration_tick)
            .saturating_sub(ctx.slot.onset_tick)
            .min(span);
        if ne > ns {
            acc.max(ne)
        } else {
            acc
        }
    });
    let mut g0 = v_end.div_ceil(120) * 120;
    if span.saturating_sub(g0) < 480 {
        if ctx.shape.gap_len >= 480 && ctx.shape.gap_off >= v_end {
            g0 = ctx.shape.gap_off;
        } else {
            return;
        }
    }
    answer_in_window(
        ev,
        ctx,
        voicing,
        base_vel,
        3,
        (g0, span),
        AnswerMode::ResolveRoot,
    );
}

#[derive(Clone, Copy)]
enum AnswerMode {
    Contour,
    ResolveRoot,
}

fn answer_in_window(
    ev: &mut Vec<TrackEvent>,
    ctx: &BarRenderCtx<'_>,
    voicing: &[u8],
    base_vel: i16,
    max_notes: usize,
    window: (u64, u64),
    mode: AnswerMode,
) {
    let (g0, mut g1) = window;
    let n = voicing.len();
    let span = ctx.slot.duration_tick.min(ctx.meter.bar_ticks());
    if g0 >= g1 || g1 - g0 < 240 || n == 0 || max_notes == 0 || g0 >= span {
        return;
    }
    g1 = g1.min(span);

    // Carve a real pocket: drop inner hits and shorten right-hand notes that ring across the answer.
    for e in ev.iter_mut() {
        let rel = e.onset_tick.saturating_sub(ctx.slot.onset_tick);
        if e.pitch >= 50 && rel < g0 && rel + e.duration_tick > g0 + 60 {
            e.duration_tick = g0 - rel;
        }
    }
    ev.retain(|e| {
        let rel = e.onset_tick.saturating_sub(ctx.slot.onset_tick);
        !(rel >= g0 && rel < g1 && e.duration_tick < (g1 - rel).saturating_add(120))
    });

    let win_len = g1 - g0;
    let mut indices: Vec<usize> = Vec::new();
    if matches!(mode, AnswerMode::ResolveRoot) {
        let root_pc = ctx.slot.chord.root_pc;
        let end_idx = voicing
            .iter()
            .enumerate()
            .filter(|(_, &p)| p % 12 == root_pc)
            .map(|(i, _)| i)
            .next_back()
            .unwrap_or(n / 2);
        let path: Vec<usize> = if end_idx >= 2 {
            vec![end_idx - 2, end_idx - 1, end_idx]
        } else if end_idx == 1 {
            vec![0, 1]
        } else {
            vec![n.saturating_sub(1).min(2), n.saturating_sub(1).min(1), 0]
        };
        for idx in path {
            let idx = idx.min(n - 1);
            if indices.last().copied() != Some(idx) {
                indices.push(idx);
            }
        }
    } else {
        let (start, offsets): (isize, &[isize]) = if n <= 2 {
            (0, &[0])
        } else if ctx.shape.contour < 0 {
            ((n - 1) as isize, &[0, -1, -2, -3])
        } else if ctx.shape.contour > 0 {
            (n.saturating_sub(3) as isize, &[0, 1, 2, 3])
        } else {
            ((n / 2).max(1).min(n - 2) as isize, &[0, 1, -1, 2])
        };
        for &d in offsets {
            let idx = (start + d).clamp(0, (n - 1) as isize) as usize;
            if indices.last().copied() != Some(idx) {
                indices.push(idx);
            }
        }
    }

    let grid: Vec<(u64, u64)> = if win_len < 480 {
        vec![(0, 120), (120, win_len.saturating_sub(120))]
    } else if max_notes >= 4 && indices.len() >= 4 {
        if win_len < 600 {
            vec![(0, 120), (120, 120), (240, 120), (360, 96)]
        } else {
            vec![
                (0, 240),
                (240, 120),
                (360, 120),
                (480, win_len.saturating_sub(504)),
            ]
        }
    } else {
        vec![
            (0, 240),
            (240, 120),
            (360, win_len.saturating_sub(384).max(96)),
        ]
    };
    let count = indices
        .len()
        .min(max_notes)
        .min(grid.len())
        .min(usize::try_from(win_len / 96).unwrap_or(1).max(1));
    if n >= 2 && !matches!(mode, AnswerMode::ResolveRoot) && !grid.is_empty() {
        push_event(
            ev,
            ctx.slot,
            span,
            voicing[0],
            g0,
            grid[0].1.min(win_len),
            (base_vel - 6).clamp(36, 100) as u8,
        );
    }
    for (i, (&vi, &(rel_off, d))) in indices.iter().zip(grid.iter()).take(count).enumerate() {
        let off = g0 + rel_off;
        if off >= g1 || off + 80 > span {
            break;
        }
        let dur = d.min(g1 - off).min(span - off);
        let lift_mid = i16::from(i > 0 && i + 1 < count) * 4;
        let resolve_dip = if i + 1 == count { 3 } else { 0 };
        let vel = (base_vel + 4 + lift_mid - resolve_dip).clamp(36, 104) as u8;
        push_event(ev, ctx.slot, span, voicing[vi], off, dur, vel);
    }
}

/// The 1–2 most musically important syncopated entrances in the slot, chosen by how long the
/// singer holds the landing note (so backing accents arrive with sustained phrases, not syllables).
pub(crate) fn priority_pushes(ctx: &BarRenderCtx<'_>, max_pushes: usize) -> Vec<(u64, u8)> {
    let span = ctx.slot.duration_tick;
    let mut scored: Vec<(u64, u64, u8)> = Vec::new();
    for n in ctx.notes {
        if n.onset_tick < ctx.slot.onset_tick || n.onset_tick >= ctx.slot.onset_tick + span {
            continue;
        }
        let rel = n.onset_tick - ctx.slot.onset_tick;
        if !rel.is_multiple_of(TICKS_PER_QUARTER) && n.duration_tick >= 180 {
            scored.push((rel, n.duration_tick, n.pitch));
        }
    }
    scored.sort_by_key(|&(rel, dur, _)| (std::cmp::Reverse(dur), rel));
    let mut picked: Vec<(u64, u8)> = Vec::new();
    for (rel, _, pitch) in scored {
        if picked.len() >= max_pushes {
            break;
        }
        // Keep picked entrances at least a dotted eighth apart so pushes stay distinct.
        if picked.iter().all(|&(prev, _)| prev.abs_diff(rel) >= 360) {
            picked.push((rel, pitch));
        }
    }
    picked.sort_by_key(|&(off, _)| off);
    picked
}

/// Extra velocity accent when a comping/arpeggio hit lands with a melodic onset.
pub(crate) fn onset_accent(ctx: &BarRenderCtx<'_>, off: u64) -> i16 {
    let abs = ctx.slot.onset_tick + off;
    let coincides = ctx.notes.iter().any(|n| n.onset_tick.abs_diff(abs) <= 50);
    if coincides {
        5
    } else {
        0
    }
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

/// Piano: voicings react to melody contour, onsets and breath windows instead of a fixed loop.
fn render_piano_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    let slot = ctx.slot;
    let span = slot.duration_tick.min(ctx.meter.bar_ticks());
    let bar_ticks = ctx.meter.bar_ticks();
    let variant = (ctx.phrase_seed % 4) as usize;
    let inv = ((ctx.phrase_seed / 4) % 3) as usize;
    let spread = if matches!(ctx.style, Style::PianoBallad | Style::Cinematic) {
        VoicingSpread::Open
    } else {
        VoicingSpread::Close
    };
    let voicing = chord_voicing(slot, 52, inv, spread);
    let root_bass = 36 + slot.chord.root_pc;
    let pcs = slot.chord.pitch_classes();
    let fifth_interval = pcs.get(2).map_or(7, |&p| (p + 12 - pcs[0]) % 12);
    let fifth_bass = root_bass + fifth_interval;
    let lift = phrase_lift(ctx.phrase_idx, ctx.phrase_pos) + ctx.shape.energy;
    let vel = |b: i16, salt: u64| {
        clamped_vel(
            b + lift,
            ctx.bar_seed.wrapping_add(salt.wrapping_mul(131)),
            5,
            40,
            108,
        )
    };
    let mut ev = Vec::new();

    // Final cadence: warm rolled chord that sustains and supports a held vocal climax.
    if ctx.phrase_pos == PhrasePos::FinalCadence {
        if ctx.bass_presence == BassPresence::Absent || ctx.style == Style::Cinematic {
            push_event(&mut ev, slot, bar_ticks, root_bass, 0, span, vel(80, 1));
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                root_bass + 12,
                0,
                span,
                vel(62, 2),
            );
        }
        let roll_step = if ctx.style == Style::Cinematic {
            80u64
        } else {
            50u64
        };
        for (i, &p) in voicing.iter().take(4).enumerate() {
            let off = (i as u64) * roll_step;
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                p,
                off,
                span.saturating_sub(off),
                vel(if i == 0 { 74 } else { 66 }, i as u64 + 3),
            );
        }
        let mid = span / 2;
        if ctx.density != ArrangeDensity::Sparse
            && overlaps_vocal(ctx, mid, span.saturating_sub(mid))
        {
            if let Some(&top) = voicing.last() {
                push_event(&mut ev, slot, bar_ticks, top, mid, span - mid, vel(62, 19));
            }
        }
        push_cadence_tail_answer(&mut ev, ctx, &voicing, 64 + lift);
        return ev;
    }

    // JazzLounge syncopated comping + real-gap answers.
    if ctx.style == Style::JazzLounge {
        let j_voicing = chord_voicing(slot, 55, inv, VoicingSpread::Close);
        if ctx.bass_presence == BassPresence::Absent {
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                root_bass,
                0,
                span.min(960),
                vel(68, 1),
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
                    vel(
                        if off == 0 { 68 } else { 60 } + onset_accent(ctx, off),
                        off + vi as u64,
                    ),
                );
            }
        }
        if ctx.shape.gap_len >= 240 {
            push_gap_answer(&mut ev, ctx, &j_voicing, 62 + lift, 3);
        }
        return ev;
    }

    // Cinematic wide rising swells shaped by melodic contour.
    if ctx.style == Style::Cinematic {
        push_event(&mut ev, slot, bar_ticks, root_bass, 0, span, vel(78, 1));
        if ctx.density != ArrangeDensity::Sparse {
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                root_bass + 12,
                0,
                span.min(960),
                vel(64, 2),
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
                    span,
                    vel(60, i as u64 + 3),
                );
            }
            return ev;
        }
        let step_dur = if ctx.density == ArrangeDensity::Full {
            240u64
        } else {
            480u64
        };
        let count = (span / step_dur) as usize;
        for idx in 0..count {
            let off = (idx as u64) * step_dur;
            let rev = idx % voicing.len();
            let vi = if ctx.shape.contour < 0 {
                voicing.len() - 1 - rev
            } else {
                rev
            };
            let mut p = voicing[vi];
            if ctx.shape.climax && idx * 2 >= count && p + 12 <= 79 {
                p += 12;
            }
            let near_peak = (off as i64 - ctx.shape.peak_off as i64).unsigned_abs() < 240;
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                p,
                off,
                (step_dur * 2).min(span - off),
                vel(if near_peak { 68 } else { 58 }, idx as u64 + 10),
            );
        }
        return ev;
    }

    // Left-hand foundation; step into the singer's syncopation or next chord approach.
    push_event(
        &mut ev,
        slot,
        bar_ticks,
        root_bass,
        0,
        span.min(960),
        vel(76, 1),
    );
    let third_interval = pcs.get(1).map_or(4, |&p| (p + 12 - pcs[0]) % 12);
    let tenth = (root_bass + 12 + third_interval).min(64);
    if ctx.style == Style::PianoBallad
        && ctx.bass_presence == BassPresence::Absent
        && ctx.density != ArrangeDensity::Sparse
        && span >= 1440
    {
        let sync_lh = priority_pushes(ctx, 1)
            .into_iter()
            .map(|(off, _)| off)
            .find(|&off| (240..span.saturating_sub(120)).contains(&off))
            .unwrap_or(720);
        push_event(
            &mut ev,
            slot,
            bar_ticks,
            fifth_bass,
            sync_lh,
            span.saturating_sub(sync_lh).min(480),
            vel(66, 2),
        );
        let oct_off = (sync_lh + 240)
            .min(span.saturating_sub(480))
            .max(720)
            .min(span - 240);
        push_event(
            &mut ev,
            slot,
            bar_ticks,
            root_bass + 12,
            oct_off,
            480,
            vel(68, 3),
        );
        if ctx.density == ArrangeDensity::Full && span >= 1920 && oct_off + 480 < span {
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                tenth,
                oct_off + 480,
                360,
                vel(62, 4),
            );
        }
    } else if ctx.density == ArrangeDensity::Full
        || (ctx.density == ArrangeDensity::Balanced && span >= 1440)
    {
        let lh_off = priority_pushes(ctx, 1)
            .first()
            .map(|&(off, _)| off)
            .filter(|&off| off >= 240 && off + 120 <= span)
            .unwrap_or(match ctx.meter {
                Meter::FourFour => 960u64.min(span.saturating_sub(240)),
                Meter::ThreeFour => 480u64.min(span.saturating_sub(240)),
            });
        let lh_pitch = if ctx.phrase_pos == PhrasePos::PhraseEnd && ctx.next_chord.is_some() {
            ctx.next_chord.map_or(fifth_bass, |n| {
                approach_pitch(slot.chord.root_pc, n.root_pc, 36)
            })
        } else if variant == 2 {
            root_bass + 12
        } else {
            fifth_bass
        };
        if lh_off > 0 && lh_off < span {
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                lh_pitch,
                lh_off,
                span.saturating_sub(lh_off).min(960),
                vel(64, 5),
            );
        }
    }

    // Phrase end or Sparse: clean rolled voicing plus a genuine call-and-response in the breath.
    if ctx.phrase_pos == PhrasePos::PhraseEnd || ctx.density == ArrangeDensity::Sparse {
        let roll_step = match variant {
            0 => 60u64,
            1 => 40u64,
            2 => 0u64,
            _ => 80u64,
        };
        for (i, &p) in voicing.iter().take(4).enumerate() {
            let off = (i as u64) * roll_step;
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                p,
                off,
                span.saturating_sub(off).min(1440),
                vel(if i == 0 { 68 } else { 62 }, i as u64 + 20),
            );
        }
        if ctx.shape.gap_len >= 240 && ctx.density != ArrangeDensity::Sparse {
            push_gap_answer(&mut ev, ctx, &voicing, 64 + lift, 3);
        }
        return ev;
    }

    // OpenTail with a clear breath window: chord cushion + answering motif in the gap.
    if ctx.activity == MelodyActivity::OpenTail && ctx.shape.gap_len >= 360 {
        for (i, &p) in voicing.iter().take(4).enumerate() {
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                p,
                (i as u64) * 24,
                600,
                vel(66, i as u64 + 30),
            );
        }
        push_gap_answer(&mut ev, ctx, &voicing, 66 + lift, 4);
        return ev;
    }

    // Variant 2: rhythmic block-chord comping accented by melody entrances.
    if variant == 2 {
        let comp_voicing = chord_voicing(slot, 55, inv % 2, VoicingSpread::Close);
        let hits: &[(u64, u64)] = match (ctx.meter, ctx.density) {
            (Meter::FourFour, ArrangeDensity::Full) => &[
                (0, 480),
                (480, 240),
                (720, 240),
                (960, 480),
                (1440, 240),
                (1680, 240),
            ],
            (Meter::FourFour, _) => &[(0, 480), (480, 240), (960, 480), (1440, 480)],
            (Meter::ThreeFour, ArrangeDensity::Full) => {
                &[(0, 480), (480, 240), (960, 240), (1200, 240)]
            }
            (Meter::ThreeFour, _) => &[(0, 480), (480, 480), (960, 480)],
        };
        for &(off, dur) in hits {
            if off >= span {
                continue;
            }
            for (vi, &p) in comp_voicing.iter().take(3).enumerate() {
                push_event(
                    &mut ev,
                    slot,
                    bar_ticks,
                    p,
                    off,
                    dur.min(span - off),
                    vel(
                        if off == 0 { 72 } else { 60 } + onset_accent(ctx, off),
                        off + vi as u64,
                    ),
                );
            }
        }
        if ctx.shape.gap_len >= 360 {
            push_gap_answer(&mut ev, ctx, &comp_voicing, 64 + lift, 3);
        }
        return ev;
    }

    // Variant 3: modern syncopated 3-3-2 feel with melodic accent lock.
    if variant == 3 {
        let comp_voicing = chord_voicing(slot, 55, (inv + 1) % 2, VoicingSpread::Close);
        let hits: &[(u64, u64)] = match (ctx.meter, ctx.density) {
            (Meter::FourFour, ArrangeDensity::Full) => &[
                (0, 360),
                (240, 240),
                (720, 360),
                (960, 240),
                (1440, 480),
                (1680, 240),
            ],
            (Meter::FourFour, _) => &[(0, 480), (720, 480), (1440, 480)],
            (Meter::ThreeFour, ArrangeDensity::Full) => {
                &[(0, 480), (480, 240), (720, 240), (960, 480)]
            }
            (Meter::ThreeFour, _) => &[(0, 480), (480, 480), (960, 480)],
        };
        for &(off, dur) in hits {
            if off >= span {
                continue;
            }
            for (vi, &p) in comp_voicing.iter().take(3).enumerate() {
                if vi == 0 || ctx.density != ArrangeDensity::Sparse || off.is_multiple_of(960) {
                    push_event(
                        &mut ev,
                        slot,
                        bar_ticks,
                        p,
                        off,
                        dur.min(span - off),
                        vel(
                            if off == 0 { 72 } else { 62 } + onset_accent(ctx, off),
                            off + vi as u64,
                        ),
                    );
                }
            }
        }
        if ctx.shape.gap_len >= 360 {
            push_gap_answer(&mut ev, ctx, &comp_voicing, 64 + lift, 3);
        }
        return ev;
    }

    // Variants 0 & 1: flowing arpeggios whose contour follows the sung phrase and swells to its peak.
    let contour_steps: &[usize] = if ctx.shape.contour > 0 {
        &[0, 1, 2, 3, 2, 1, 2, 3]
    } else if ctx.shape.contour < 0 {
        &[3, 2, 1, 0, 1, 2, 1, 0]
    } else {
        &[0, 1, 2, 1, 0, 2, 1, 2]
    };
    let step_dur = if ctx.meter == Meter::ThreeFour {
        320u64
    } else {
        240u64
    };
    for (idx, &vi) in contour_steps.iter().enumerate() {
        let off = (idx as u64) * step_dur;
        if off >= span {
            break;
        }
        if ctx.density == ArrangeDensity::Sparse && idx % 2 == 1 {
            continue;
        }
        let p = voicing[vi % voicing.len()];
        let near_peak = (off as i64 - ctx.shape.peak_off as i64).unsigned_abs() <= 240;
        let accent = if off.is_multiple_of(TICKS_PER_QUARTER) {
            7
        } else {
            0
        };
        let dur = if ctx.density == ArrangeDensity::Full {
            step_dur * 3 / 2
        } else {
            step_dur
        };
        push_event(
            &mut ev,
            slot,
            bar_ticks,
            p,
            off,
            dur.min(span - off),
            vel(
                58 + accent + if near_peak { 6 } else { 0 } + onset_accent(ctx, off),
                idx as u64,
            ),
        );
    }
    if ctx.shape.gap_len >= 240 {
        push_gap_answer(&mut ev, ctx, &voicing, 62 + lift, 3);
    }
    ev
}

/// Keyboard (Rhodes EP / FM EP / Warm Organ): groove locked to melody entrances and breath windows.
fn render_keyboard_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    let slot = ctx.slot;
    let span = slot.duration_tick.min(ctx.meter.bar_ticks());
    let bar_ticks = ctx.meter.bar_ticks();
    let variant = (ctx.phrase_seed % 4) as usize;
    let inv = ((ctx.phrase_seed / 4) % 3) as usize;
    let voicing = chord_voicing(slot, 54, inv, VoicingSpread::Close);
    let lift = phrase_lift(ctx.phrase_idx, ctx.phrase_pos) + ctx.shape.energy;
    let vel = |b: i16, salt: u64| {
        clamped_vel(
            b + lift,
            ctx.bar_seed.wrapping_add(salt.wrapping_mul(97)),
            5,
            44,
            108,
        )
    };
    let is_organ = ctx.timbre == TrackTimbre::WarmOrgan;
    let is_rhodes = ctx.timbre == TrackTimbre::RhodesEp;
    let mut ev = Vec::new();

    if ctx.phrase_pos == PhrasePos::FinalCadence {
        let roll = if is_rhodes || ctx.style == Style::LofiChill {
            28u64
        } else {
            0u64
        };
        for (i, &p) in voicing.iter().enumerate() {
            let off = (i as u64) * roll;
            push_event(&mut ev, slot, bar_ticks, p, off, span, vel(72, i as u64));
        }
        push_cadence_tail_answer(&mut ev, ctx, &voicing, 62 + lift);
        return ev;
    }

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
            if off >= span {
                continue;
            }
            for &p in &voicing {
                push_event(
                    &mut ev,
                    slot,
                    bar_ticks,
                    p,
                    off,
                    dur.min(span - off),
                    vel(if off == 0 { 76 } else { 64 } + onset_accent(ctx, off), off),
                );
            }
        }
        if ctx.shape.gap_len >= 240 {
            push_gap_answer(&mut ev, ctx, &voicing, 66 + lift, 3);
        }
        return ev;
    }

    if ctx.style == Style::LofiChill {
        let chord_hits: &[(u64, u64)] = match ctx.density {
            ArrangeDensity::Sparse => &[(0, 1440)],
            ArrangeDensity::Balanced => &[(0, 960), (960, 720)],
            ArrangeDensity::Full => &[(0, 720), (840, 480), (1440, 420)],
        };
        for &(off, dur) in chord_hits {
            if off >= span {
                continue;
            }
            for (i, &p) in voicing.iter().enumerate() {
                let roll = (i as u64) * 32;
                push_event(
                    &mut ev,
                    slot,
                    bar_ticks,
                    p,
                    off + roll,
                    dur.min(span.saturating_sub(off)),
                    vel(if off == 0 { 70 } else { 60 }, off + i as u64),
                );
            }
        }
        if ctx.shape.gap_len >= 360 && ctx.density != ArrangeDensity::Sparse {
            push_gap_answer(&mut ev, ctx, &voicing, 62 + lift, 2);
        }
        return ev;
    }

    if ctx.style == Style::JazzLounge {
        let hits: &[(u64, u64)] = match ctx.density {
            ArrangeDensity::Sparse => &[(0, 1200)],
            ArrangeDensity::Balanced => &[(240, 600), (1200, 480)],
            ArrangeDensity::Full => &[(0, 480), (720, 360), (1200, 480)],
        };
        for &(off, dur) in hits {
            if off >= span {
                continue;
            }
            for (i, &p) in voicing.iter().take(4).enumerate() {
                let roll = (i as u64) * 20;
                push_event(
                    &mut ev,
                    slot,
                    bar_ticks,
                    p,
                    off + roll,
                    dur,
                    vel(60, off + i as u64),
                );
            }
        }
        if ctx.shape.gap_len >= 240 {
            push_gap_answer(&mut ev, ctx, &voicing, 62 + lift, 3);
        }
        return ev;
    }

    // Default / LightPop: keep the groove identity, then lock accents to melody syncopation
    // and answer in real vocal breaths.
    let mut hits: Vec<(u64, u64, bool)> = match (ctx.meter, ctx.phrase_pos, ctx.density, variant) {
        (Meter::FourFour, PhrasePos::PhraseEnd, ArrangeDensity::Sparse, _) => vec![(0, 960, false)],
        (Meter::FourFour, PhrasePos::PhraseEnd, ArrangeDensity::Full, 0 | 2) => {
            vec![(0, 960, false), (960, 480, false), (1440, 480, false)]
        }
        (Meter::FourFour, PhrasePos::PhraseEnd, ArrangeDensity::Full, _) => {
            vec![(0, 720, false), (720, 480, false), (1200, 720, false)]
        }
        (Meter::FourFour, PhrasePos::PhraseEnd, _, 0 | 1) => vec![(0, 960, false)],
        (Meter::FourFour, PhrasePos::PhraseEnd, _, _) => vec![(0, 720, false), (960, 720, false)],
        (Meter::ThreeFour, PhrasePos::PhraseEnd, ArrangeDensity::Full, _) => {
            vec![(0, 720, false), (720, 480, false)]
        }
        (Meter::ThreeFour, PhrasePos::PhraseEnd, _, _) => vec![(0, 720, false)],

        (Meter::FourFour, _, ArrangeDensity::Sparse, 0) => vec![(0, 960, false), (960, 480, false)],
        (Meter::FourFour, _, ArrangeDensity::Sparse, 1) => {
            vec![(0, 720, false), (1200, 480, false)]
        }
        (Meter::FourFour, _, ArrangeDensity::Sparse, 2) => vec![(0, 1440, false)],
        (Meter::FourFour, _, ArrangeDensity::Sparse, _) => {
            vec![(240, 720, false), (1200, 480, false)]
        }

        (Meter::FourFour, _, ArrangeDensity::Balanced, 0) => {
            vec![(0, 360, false), (720, 240, false), (1200, 480, false)]
        }
        (Meter::FourFour, _, ArrangeDensity::Balanced, 1) => {
            vec![
                (0, 480, false),
                (480, 240, false),
                (960, 480, false),
                (1440, 240, false),
            ]
        }
        (Meter::FourFour, _, ArrangeDensity::Balanced, 2) => {
            vec![(0, 720, false), (960, 360, false), (1440, 360, false)]
        }
        (Meter::FourFour, _, ArrangeDensity::Balanced, _) => {
            vec![
                (0, 240, false),
                (240, 240, true),
                (720, 240, false),
                (1200, 240, true),
            ]
        }

        (Meter::FourFour, _, ArrangeDensity::Full, 0) => vec![
            (0, 360, false),
            (480, 240, false),
            (720, 240, false),
            (1200, 360, false),
            (1680, 240, false),
        ],
        (Meter::FourFour, _, ArrangeDensity::Full, 1) => vec![
            (0, 240, false),
            (480, 240, false),
            (720, 240, false),
            (960, 360, false),
            (1440, 240, false),
            (1680, 240, false),
        ],
        (Meter::FourFour, _, ArrangeDensity::Full, 2) => vec![
            (0, 480, false),
            (480, 240, false),
            (960, 240, false),
            (1200, 240, false),
            (1440, 480, false),
        ],
        (Meter::FourFour, _, ArrangeDensity::Full, _) => vec![
            (0, 240, false),
            (240, 240, true),
            (720, 240, false),
            (960, 240, false),
            (1200, 240, true),
            (1680, 240, true),
        ],

        (Meter::ThreeFour, _, ArrangeDensity::Sparse, 0 | 2) => vec![(0, 960, false)],
        (Meter::ThreeFour, _, ArrangeDensity::Sparse, _) => {
            vec![(0, 480, false), (960, 480, false)]
        }
        (Meter::ThreeFour, _, ArrangeDensity::Balanced, 0 | 1) => {
            vec![(0, 360, false), (720, 480, false)]
        }
        (Meter::ThreeFour, _, ArrangeDensity::Balanced, _) => {
            vec![(0, 480, false), (480, 360, false), (960, 360, false)]
        }
        (Meter::ThreeFour, _, ArrangeDensity::Full, 0 | 2) => {
            vec![(0, 360, false), (480, 360, false), (960, 360, false)]
        }
        (Meter::ThreeFour, _, ArrangeDensity::Full, _) => vec![
            (0, 240, false),
            (480, 240, false),
            (720, 240, false),
            (960, 240, false),
            (1200, 240, false),
        ],
    };

    // Anchor beat 1 when the singer enters on the downbeat (no perpetual late entry).
    let lead_starts_here = ctx
        .notes
        .iter()
        .any(|n| n.onset_tick >= slot.onset_tick && n.onset_tick <= slot.onset_tick + 60);
    if lead_starts_here && !hits.iter().any(|h| h.0 == 0) {
        hits.push((0, 240, false));
    }

    // Echo up to 2 sustained offbeat vocal entrances with tight EP chord stabs.
    if ctx.density != ArrangeDensity::Sparse {
        let max_pushes = if ctx.density == ArrangeDensity::Full {
            2
        } else {
            1
        };
        for (off, _) in priority_pushes(ctx, max_pushes) {
            if hits.len() >= 6 || off >= span.saturating_sub(100) {
                continue;
            }
            if hits.iter().all(|h| h.0.abs_diff(off) >= 110) {
                hits.push((off, 180, true));
            }
        }
    }
    hits.sort_by_key(|h| h.0);
    hits.dedup_by_key(|h| h.0);

    for &(off, dur, stab) in &hits {
        if off >= span {
            continue;
        }
        let base_dur = if is_organ { dur + 120 } else { dur };
        let roll = if is_rhodes && off == 0 { 16u64 } else { 0u64 };
        for (i, &p) in voicing.iter().enumerate() {
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                p,
                off + (i as u64) * roll,
                base_dur.min(span - off),
                vel(
                    if stab {
                        72
                    } else if off == 0 {
                        76
                    } else {
                        66
                    } + onset_accent(ctx, off),
                    off + i as u64,
                ),
            );
        }
    }

    if ctx.shape.gap_len >= 360 && ctx.density != ArrangeDensity::Sparse {
        push_gap_answer(&mut ev, ctx, &voicing, 64 + lift, 3);
    }
    ev
}

/// Guitar: strum/fingerpick patterns with chord-safe voicings, accent locks, and gap answers.
fn render_guitar_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    let slot = ctx.slot;
    let span = slot.duration_tick.min(ctx.meter.bar_ticks());
    let bar_ticks = ctx.meter.bar_ticks();
    let beat = TICKS_PER_QUARTER;
    let variant = (ctx.phrase_seed % 4) as usize;
    let inv = ((ctx.phrase_seed / 4) % 3) as usize;
    let voices = chord_voicing(slot, 52, inv, VoicingSpread::Close);
    let top = voices.len().saturating_sub(1);
    let mid = 1.min(top);
    let lift = phrase_lift(ctx.phrase_idx, ctx.phrase_pos) + ctx.shape.energy;
    let vel = |b: i16| clamped_vel(b + lift, ctx.bar_seed, 5, 42, 102);

    if ctx.phrase_pos == PhrasePos::FinalCadence {
        let mut ev = Vec::new();
        for (i, &p) in voices.iter().enumerate() {
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                p,
                (i as u64) * 28,
                span,
                vel(if i == 0 { 68 } else { 62 }),
            );
        }
        push_cadence_tail_answer(&mut ev, ctx, &voices, 60 + lift);
        return ev;
    }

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
            if off >= span {
                continue;
            }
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
                    dur.min(span - off),
                    vel(if dir == StrumDir::Down { 68 } else { 56 } + onset_accent(ctx, off)),
                );
            }
        }
        if ctx.shape.gap_len >= 240 {
            push_gap_answer(&mut ev, ctx, &voices, 64 + lift, 3);
        }
        return ev;
    }

    if ctx.style == Style::LofiChill || ctx.timbre == TrackTimbre::NylonGuitar {
        let mut ev = Vec::new();
        let bass_p = voices[0].saturating_sub(12).max(40);
        push_event(&mut ev, slot, bar_ticks, bass_p, 0, span.min(960), vel(64));
        let hits: &[(u64, u64)] = match ctx.density {
            ArrangeDensity::Sparse => &[(0, 960)],
            ArrangeDensity::Balanced => &[(240, 480), (960, 480), (1440, 360)],
            ArrangeDensity::Full => &[(240, 360), (480, 360), (960, 480), (1200, 240), (1440, 360)],
        };
        for &(off, dur) in hits {
            if off >= span {
                continue;
            }
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                voices[mid],
                off,
                dur.min(span - off),
                vel(58),
            );
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                voices[top],
                off + 24,
                dur.min(span - off),
                vel(54 + onset_accent(ctx, off)),
            );
        }
        if ctx.shape.gap_len >= 240 {
            push_gap_answer(&mut ev, ctx, &voices, 60 + lift, 3);
        }
        return ev;
    }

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
        let mut events = Vec::with_capacity(strums.len() * 3 + 4);
        for &(off, dur, dir) in strums {
            if off >= span {
                continue;
            }
            let n = voices.len();
            let accent: i16 =
                if off == 480 || off == 1440 { 6 } else { 0 } + onset_accent(ctx, off);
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
                    dur.min(span.saturating_sub(off)),
                    vel(if dir == StrumDir::Down {
                        68 + accent
                    } else {
                        56 + accent
                    }),
                );
            }
        }
        if ctx.shape.gap_len >= 240 {
            push_gap_answer(&mut events, ctx, &voices, 64 + lift, 3);
        }
        return events;
    }

    // Alternating-bass Travis picking / fingerstyle; open space answers land in real breath gaps.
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

    let beats = span / beat;
    let mut events = Vec::with_capacity(pattern.len() + 6);
    for (idx, &(step, vi)) in pattern.iter().enumerate() {
        let off = step * beat / 2;
        if off >= span || step >= beats * 2 {
            break;
        }
        let next_off = pattern
            .get(idx + 1)
            .map_or(span, |&(next, _)| next * beat / 2)
            .min(span);
        let space = next_off.saturating_sub(off).max(120);
        let pitch = if step == 4 && vi == 0 && voices.len() >= 3 {
            voices[2] - 12
        } else {
            voices[vi.min(top)]
        };
        push_event(
            &mut events,
            slot,
            bar_ticks,
            pitch,
            off,
            (space.min(beat * 3 / 2) * 7 / 8).min(span - off),
            vel(if idx == 0 { 70 } else { 58 } + onset_accent(ctx, off)),
        );
    }
    if ctx.shape.gap_len >= 240 {
        push_gap_answer(&mut events, ctx, &voices, 62 + lift, 3);
    }
    events
}

/// Strings: orchestral counter-lines following melody contour, dynamics, and phrase peaks.
fn render_strings_bar(ctx: &BarRenderCtx<'_>) -> Vec<TrackEvent> {
    let slot = ctx.slot;
    let span = slot.duration_tick.min(ctx.meter.bar_ticks());
    let bar_ticks = ctx.meter.bar_ticks();
    let variant = (ctx.phrase_seed % 4) as usize;
    let pcs = slot.chord.pitch_classes();
    let lift = phrase_lift(ctx.phrase_idx, ctx.phrase_pos) + ctx.shape.energy;
    let vel = |b: i16| clamped_vel(b + lift, ctx.bar_seed, 5, 36, 96);
    let base_vel = match ctx.density {
        ArrangeDensity::Sparse => 52,
        ArrangeDensity::Balanced => 62,
        ArrangeDensity::Full => 70,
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
            span,
            vel(base_vel + 4),
        );
        for &p in voicing.iter().take(3) {
            push_event(&mut ev, slot, bar_ticks, p, 0, span, vel(base_vel));
        }
        push_cadence_tail_answer(&mut ev, ctx, &voicing, base_vel + 2);
        return ev;
    }

    if ctx.timbre == TrackTimbre::PizzicatoStrings
        || (variant == 3
            && ctx.density != ArrangeDensity::Sparse
            && ctx.timbre != TrackTimbre::SlowStrings)
    {
        let voicing = chord_voicing(slot, 55, variant, VoicingSpread::Close);
        let beat = TICKS_PER_QUARTER;
        let beats = span / beat;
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
                vel(if b == 0 { base_vel + 8 } else { base_vel } + onset_accent(ctx, off)),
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
        if ctx.shape.gap_len >= 240 {
            push_gap_answer(&mut ev, ctx, &voicing, base_vel + lift, 2);
        }
        return ev;
    }

    if matches!(ctx.style, Style::Cinematic | Style::WarmStrings) && span >= 960 {
        let half = span / 2;
        let root_cello = 48 + slot.chord.root_pc;
        let third_pc = pcs.get(1).copied().unwrap_or(slot.chord.root_pc);
        let fifth_pc = pcs.get(2).copied().unwrap_or(third_pc);
        let color_pc = pcs.get(3).copied().unwrap_or(fifth_pc);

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
                span - half,
                vel(base_vel + 4),
            );
        } else {
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                root_cello,
                0,
                span,
                vel(base_vel - 2),
            );
        }

        push_event(
            &mut ev,
            slot,
            bar_ticks,
            55 + ((fifth_pc + 5) % 12),
            0,
            span,
            vel(base_vel - 4),
        );

        if ctx.density != ArrangeDensity::Sparse {
            let v_lo = 60 + third_pc;
            let v_hi = 60 + color_pc;
            let (p1, p2) = if ctx.shape.contour > 0 {
                (v_lo, v_hi.max(v_lo))
            } else if ctx.shape.contour < 0 {
                (v_hi.max(v_lo), v_lo)
            } else {
                (v_lo, v_hi)
            };
            push_event(&mut ev, slot, bar_ticks, p1, 0, half, vel(base_vel));
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                p2,
                half,
                span - half,
                vel(base_vel + 6),
            );
            if ctx.shape.climax && ctx.density == ArrangeDensity::Full {
                let top = p2.max(p1);
                if top + 12 <= 81 {
                    push_event(
                        &mut ev,
                        slot,
                        bar_ticks,
                        top + 12,
                        half,
                        span - half,
                        vel(base_vel),
                    );
                }
            }
        }
        return ev;
    }

    if variant == 1 && span >= 960 && ctx.density != ArrangeDensity::Sparse {
        let half = span / 2;
        let voicing = chord_voicing(slot, 55, variant, VoicingSpread::Close);
        for (i, &p1) in voicing.iter().take(3).enumerate() {
            let p2 = voicing[(i + if ctx.shape.contour >= 0 { 1 } else { 0 }) % voicing.len()];
            push_event(&mut ev, slot, bar_ticks, p1, 0, half, vel(base_vel));
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                p2.max(p1),
                half,
                span - half,
                vel(base_vel + 4),
            );
        }
        return ev;
    }

    let voices_n = match ctx.density {
        ArrangeDensity::Sparse => 2,
        ArrangeDensity::Balanced => 3,
        ArrangeDensity::Full => pcs.len().min(4),
    };
    for &pc in pcs.iter().take(voices_n) {
        let pitch = 55 + ((pc + 5) % 12);
        push_event(&mut ev, slot, bar_ticks, pitch, 0, span, vel(base_vel));
    }
    if ctx.density == ArrangeDensity::Full {
        if let Some(&root_pc) = pcs.first() {
            push_event(
                &mut ev,
                slot,
                bar_ticks,
                48 + root_pc,
                0,
                span,
                vel(base_vel - 6),
            );
        }
    }
    ev
}
