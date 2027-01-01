//! Engraving in 9 px staff spaces. Musical symbols are local paths.
use super::{midi_to_diatonic_step, xml_escape};
use humfolio_core::{build_measure_layout, ChordSlot, MeasureItem, Melody, Result, ScoreFragment};
use std::{collections::BTreeMap, fmt::Write as _};
use unicode_segmentation::UnicodeSegmentation;

const STEP: f64 = 4.5;
const LEFT: f64 = 30.;
const SHARPS: [i32; 7] = [38, 35, 39, 36, 33, 37, 34];
const FLATS: [i32; 7] = [34, 37, 33, 36, 32, 35, 31];

pub(crate) fn bass_clef(m: &Melody) -> bool {
    m.notes().iter().filter(|n| n.pitch < 60).count() * 2 > m.notes().len()
}

fn accidental(svg: &mut String, x: f64, y: f64, alter: i8) {
    let d = match alter {
        1 => "M-2 -8V10 M2 -10V8 M-4 -2L4 -5 M-4 4L4 1",
        -1 => "M-2 -12V5 Q6 0 3 -3 Q1 -5 -2 -1",
        _ => "M-2 -9V4L2 2V9 M2 2V-4L-2 -2",
    };
    let _ = writeln!(
        svg,
        r#"<path data-alter="{alter}" transform="translate({x:.1} {y:.1})" d="{d}" fill="none" stroke="currentColor" stroke-width="1.4"/>"#
    );
}

fn clef(svg: &mut String, top: f64, bottom: i32) {
    let (name, d) = if bottom == 18 {
        ("bass","M4 10C-2 4 10 -4 16 4C24 15 11 27 1 30C13 23 17 13 13 5C10 0 4 3 4 7C10 3 11 15 4 10Z M21 5a1.7 1.7 0 1 0 3.4 0a1.7 1.7 0 1 0 -3.4 0 M21 14a1.7 1.7 0 1 0 3.4 0a1.7 1.7 0 1 0 -3.4 0")
    } else {
        ("treble","M12 31 C1 26 12 12 21 22 C30 34 9 42 3 29 C-5 14 27 4 15 -16 C4 -10 14 17 16 33 C19 48 12 53 6 47 C2 42 11 39 12 45 C12 47 10 48 9 48 C19 52 16 35 14 25 C10 6 6 -9 15 -12 C20 -3 -2 14 0 26 C3 48 32 37 24 21 C18 8 -3 22 12 31Z")
    };
    let _ = writeln!(
        svg,
        r#"<path data-clef="{name}" transform="translate(35 {top:.1})" d="{d}"/>"#
    );
}

fn dot(svg: &mut String, x: f64, y: f64) {
    let _ = writeln!(
        svg,
        r#"<circle data-dot="1" cx="{:.1}" cy="{y:.1}" r="1.6"/>"#,
        x + 9.
    );
}

fn rest(svg: &mut String, x: f64, y: f64, duration: u64) {
    let d = match duration {
        1920.. => "M-5 -9h10v4h-10Z",
        960.. => "M-5 0h10v-4h-10Z",
        480.. => "M-3 -12L4 -4L0 1L4 6Q-4 3 0 11Q-9 4 0 3L-4 -2L0 -6Z",
        240.. => "M-4 -6Q-3 -11 0 -6Q2 -4 5 -8L0 9H-2L2 -4Q-4 -1 -4 -6Z",
        _ => {
            "M-4 -8Q-3 -13 0 -8Q2 -6 5 -10L0 10H-2L0 2Q-7 5 -5 0Q-4 -3 -1 0L1 -1L2 -6Q-4 -3 -4 -8Z"
        }
    };
    let _ = writeln!(
        svg,
        r#"<path data-rest="{duration}" transform="translate({x:.1} {y:.1})" d="{d}"/>"#
    );
    if dotted(duration) {
        dot(svg, x, y - STEP);
    }
}
fn dotted(t: u64) -> bool {
    matches!(t, 90 | 180 | 360 | 720 | 1440)
}

fn tie(svg: &mut String, from: f64, to: f64, y: f64, kind: &str) {
    let d = (to - from) * 0.33;
    let _ = writeln!(
        svg,
        r#"<path data-tie="{kind}" d="M{from:.1} {y:.1} c{d:.1} 9 {:.1} 9 {:.1} 0" stroke="currentColor" stroke-width="1.6" fill="none"/>"#,
        2. * d,
        to - from
    );
}

struct Head<'a> {
    frag: &'a ScoreFragment,
    x: f64,
    y: f64,
}

fn stems(svg: &mut String, group: &[Head<'_>], center: f64) {
    if group.is_empty() {
        return;
    }
    let direction = if group.iter().map(|n| n.y).sum::<f64>() <= center * group.len() as f64 {
        1.
    } else {
        -1.
    };
    let stem_x = |n: &Head<'_>| n.x - direction * 4.8;
    let tip = group
        .iter()
        .map(|n| direction * n.y)
        .fold(f64::NEG_INFINITY, f64::max)
        * direction
        + direction * 26.;
    for (idx, h) in group.iter().enumerate() {
        if h.frag.duration_tick >= 1920 {
            continue;
        }
        let x = stem_x(h);
        let _ = writeln!(
            svg,
            r#"<path d="M{x:.1} {:.1}V{tip:.1}" stroke="currentColor" stroke-width="1.3"/>"#,
            h.y
        );
        if h.frag.duration_tick >= 480 {
            continue;
        }
        let levels = if h.frag.duration_tick >= 240 { 1 } else { 2 };
        for level in 0..levels {
            let y = tip - direction * 6. * f64::from(level);
            if group.len() == 1 {
                let _ = writeln!(
                    svg,
                    r#"<path d="M{x:.1} {y:.1}q11 {:.1} 6 {:.1}q2 {:.1} -6 {:.1}Z"/>"#,
                    -direction * 6.,
                    -direction * 16.,
                    direction * 8.,
                    direction * 12.
                );
            } else {
                let connects = |n: &Head<'_>| level == 0 || n.frag.duration_tick < 240;
                let to = if let Some(next) = group.get(idx + 1).filter(|n| connects(n)) {
                    stem_x(next)
                } else if idx > 0 && connects(&group[idx - 1]) {
                    continue;
                } else if idx == 0 {
                    x + 9.
                } else {
                    x - 9.
                };
                let _ = writeln!(
                    svg,
                    r#"<path data-beam="{level}" d="M{x:.1} {y:.1}H{to:.1}" stroke="currentColor" stroke-width="3.7"/>"#
                );
            }
        }
    }
}

// Split composite durations at beat boundaries, preserving exact ticks.
fn spell(items: &[MeasureItem]) -> Vec<MeasureItem> {
    let mut out = Vec::new();
    for item in items {
        let (onset, duration) = match item {
            MeasureItem::Note(n) => (n.onset_in_bar, n.duration_tick),
            MeasureItem::Rest {
                onset_in_bar,
                duration_tick,
                ..
            } => (*onset_in_bar, *duration_tick),
        };
        let mut offset = 0;
        while offset < duration {
            let remaining = duration - offset;
            let pos = onset + offset;
            let limit = if !pos.is_multiple_of(480) && pos % 480 + remaining > 480 {
                480 - pos % 480
            } else {
                remaining
            };
            let amount = [1920, 1440, 960, 720, 480, 360, 240, 180, 120, 90, 60]
                .into_iter()
                .find(|&d| d <= limit)
                .unwrap_or(limit);
            out.push(match item {
                MeasureItem::Note(n) => MeasureItem::Note(ScoreFragment {
                    abs_onset_tick: n.abs_onset_tick + offset,
                    onset_in_bar: pos,
                    duration_tick: amount,
                    tie_start: n.tie_start || amount < remaining,
                    tie_stop: n.tie_stop || offset > 0,
                    ..n.clone()
                }),
                MeasureItem::Rest { bar_index, .. } => MeasureItem::Rest {
                    bar_index: *bar_index,
                    onset_in_bar: pos,
                    duration_tick: amount,
                },
            });
            offset += amount;
        }
    }
    out
}
pub fn render_staff_svg(
    m: &Melody,
    chords: Option<&[ChordSlot]>,
    title: &str,
    bars_per_system: usize,
) -> Result<String> {
    render_staff_at_width(m, chords, title, bars_per_system, 820)
}

/// Dense measures may expand the requested logical width to retain readable gaps.
pub fn render_staff_at_width(
    m: &Melody,
    chords: Option<&[ChordSlot]>,
    title: &str,
    bars_per_system: usize,
    width: usize,
) -> Result<String> {
    let bars: Vec<_> = build_measure_layout(m.notes(), m.meter(), m.pickup_ticks())?
        .into_iter()
        .map(|(bar, items)| (bar, spell(&items)))
        .collect();
    let flats = m.key_sig().fifths < 0;
    let fifths = usize::from(m.key_sig().fifths.unsigned_abs().min(7));
    let bottom = if bass_clef(m) { 18 } else { 30 };
    let signs = if flats {
        &FLATS[..fifths]
    } else {
        &SHARPS[..fifths]
    };
    let signature = if flats { -1 } else { 1 };
    let start = 92. + 11. * fifths as f64;
    let minimum = |items: &[MeasureItem]| (items.len() as f64 * 38. + 14.).max(142.);
    let title_cols = (width.max(320) - 60) / 24;
    let width = bars
        .iter()
        .map(|(_, v)| start + minimum(v) + LEFT)
        .fold(width.max(320) as f64, f64::max);
    let span = width - start - LEFT;
    let mut rows = Vec::new();
    let mut offset = 0;
    while offset < bars.len() {
        let mut required = 0.;
        let mut count = 0;
        for (_, v) in bars[offset..].iter().take(bars_per_system.max(1)) {
            let w = minimum(v);
            if count > 0 && required + w > span {
                break;
            }
            required += w;
            count += 1;
        }
        rows.push((&bars[offset..offset + count], required));
        offset += count;
    }
    let chars = title.graphemes(true).collect::<Vec<_>>();
    let lines = chars.chunks(title_cols);
    let header = 28. * lines.len().saturating_sub(1) as f64;
    let steps = m
        .notes()
        .iter()
        .map(|n| midi_to_diatonic_step(n.pitch, flats) - bottom);
    let high = f64::from((steps.clone().max().unwrap_or(8) - 8).max(0)) * STEP;
    let low = f64::from((-steps.min().unwrap_or(0)).max(0)) * STEP;
    let chord_gap = (high + 24.).max(31.);
    let first = header + 87. + chord_gap;
    let stride = 106. + chord_gap + low;
    let height = first + stride * rows.len().saturating_sub(1) as f64 + 88. + low;
    let mut svg = String::with_capacity(8192);
    let _ = writeln!(
        svg,
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" width="{width}" height="{height}" data-view="staff" color="#142439" fill="#142439" font-family="sans-serif"><rect width="{width}" height="{height}" fill="white"/>"##
    );
    let mid = width / 2.;
    for (i, line) in lines.enumerate() {
        let _ = writeln!(
            svg,
            r#"<text x="{mid}" y="{}" text-anchor="middle" font-size="22" font-weight="700">{}</text>"#,
            38 + i * 28,
            xml_escape(&line.concat())
        );
    }
    let _ = writeln!(
        svg,
        r#"<text x="{mid}" y="{}" text-anchor="middle" font-size="12">{}/4 · {} BPM · v{}</text>"#,
        header + 62.,
        m.meter().beats_per_bar(),
        m.bpm(),
        m.version_no()
    );
    for (index, (row, required)) in rows.iter().enumerate() {
        let top = first + stride * index as f64;
        let base = top + 36.;
        for line in 0..5 {
            let y = top + f64::from(line) * 9.;
            let _ = writeln!(
                svg,
                r#"<path d="M{LEFT} {y}H{}" stroke="currentColor" stroke-width=".9"/>"#,
                width - LEFT
            );
        }
        clef(&mut svg, top, bottom);
        for (i, &step) in signs.iter().enumerate() {
            let delta = if bottom == 18 { 2 } else { 0 };
            accidental(
                &mut svg,
                70. + i as f64 * 11.,
                base - f64::from(step - 30 - delta) * STEP,
                signature,
            );
        }
        let _ = writeln!(
            svg,
            r#"<text x="{}" y="{}" text-anchor="middle" font-size="17" font-weight="700">{}<tspan x="{}" dy="18">4</tspan></text>"#,
            start - 12.,
            top + 15.,
            m.meter().beats_per_bar(),
            start - 12.
        );
        let mut bx = start;
        let mut pending = None;
        for (bar, items) in row.iter() {
            let w = minimum(items) * span / required;
            let end = bx + w;
            let cap = if *bar == 0 {
                m.pickup_ticks()
            } else {
                m.meter().bar_ticks()
            };
            let bar_start = if *bar == 0 {
                0
            } else {
                m.pickup_ticks() + u64::from(*bar - 1) * cap
            };
            for slot in chords
                .unwrap_or_default()
                .iter()
                .filter(|s| s.bar_index == *bar)
            {
                let x = bx + 6. + w * slot.onset_tick.saturating_sub(bar_start) as f64 / cap as f64;
                let _ = writeln!(
                    svg,
                    r##"<text x="{x:.1}" y="{}" font-size="12" fill="#247265">{}</text>"##,
                    top - chord_gap,
                    xml_escape(&slot.chord.display_name(flats))
                );
            }
            let mut changes = BTreeMap::new();
            let mut heads = Vec::new();
            for (i, item) in items.iter().enumerate() {
                let tick = match item {
                    MeasureItem::Note(n) => n.onset_in_bar,
                    MeasureItem::Rest { onset_in_bar, .. } => *onset_in_bar,
                };
                let x = bx
                    + 24.
                    + 38. * i as f64
                    + (w - minimum(items)).max(0.) * tick as f64 / cap as f64;
                let MeasureItem::Note(n) = item else {
                    if let MeasureItem::Rest { duration_tick, .. } = item {
                        rest(&mut svg, x, top + 18., *duration_tick);
                    }
                    continue;
                };
                let step = midi_to_diatonic_step(n.pitch, flats);
                let y = base - f64::from(step - bottom) * STEP;
                let chromatic = matches!(n.pitch % 12, 1 | 3 | 6 | 8 | 10);
                let alteration = if chromatic { signature } else { 0 };
                let default = if signs.iter().any(|s| s % 7 == step.rem_euclid(7)) {
                    signature
                } else {
                    0
                };
                if !n.tie_stop && changes.insert(step, alteration).unwrap_or(default) != alteration
                {
                    accidental(&mut svg, x - 14., y, alteration);
                }
                let pos = step - bottom;
                for line in (10..=pos)
                    .step_by(2)
                    .chain((2..=-pos).step_by(2).map(|l| -l))
                {
                    let ly = base - f64::from(line) * STEP;
                    let _ = writeln!(
                        svg,
                        r#"<path d="M{:.1} {ly:.1}h17" stroke="currentColor"/>"#,
                        x - 8.5
                    );
                }
                let fill = if n.duration_tick >= 960 {
                    "white"
                } else {
                    "currentColor"
                };
                let _ = writeln!(
                    svg,
                    r#"<ellipse cx="{x:.1}" cy="{y:.1}" rx="5.2" ry="3.8" transform="rotate(-16 {x:.1} {y:.1})" fill="{fill}" stroke="currentColor" stroke-width="1.3" data-event-id="{}"/>"#,
                    xml_escape(&n.event_id)
                );
                if dotted(n.duration_tick) {
                    dot(&mut svg, x, if pos % 2 == 0 { y - STEP } else { y });
                }
                if n.tie_stop {
                    if let Some((a, _)) = pending.take() {
                        svg.push_str("<g data-tie=\"start\">");
                        tie(&mut svg, a, x - 5., y + 6., "stop");
                        svg.push_str("</g>");
                    } else {
                        tie(&mut svg, start + 1., x - 5., y + 6., "stop");
                    }
                }
                if n.tie_start {
                    pending = Some((x + 5., y + 6.));
                }
                heads.push(Head { frag: n, x, y });
            }
            for group in heads.chunk_by(|a, b| {
                a.frag.duration_tick < 480
                    && b.frag.duration_tick < 480
                    && a.frag.onset_in_bar / 480 == b.frag.onset_in_bar / 480
                    && a.frag.onset_in_bar + a.frag.duration_tick == b.frag.onset_in_bar
                    && (a.y - b.y).abs() < 36.
            }) {
                stems(&mut svg, group, top + 18.);
            }
            let _ = writeln!(
                svg,
                r#"<path d="M{end:.1} {top}V{base}" stroke="currentColor"/>"#
            );
            bx = end;
        }
        if let Some((x, y)) = pending {
            tie(&mut svg, x, bx - 1., y, "start");
        }
    }
    svg.push_str("</svg>");
    Ok(svg)
}
