#![forbid(unsafe_code)]

//! Single-source vector SVG rendering for Staff (printing/PDF + Staff view) and PitchRoll view (`02 §7.5 / T-U03`).

use std::fmt::Write as _;

use humfolio_core::{KeySignature, Meter, ScoreNote};

mod engraving;
pub(crate) use engraving::bass_clef;
pub use engraving::{render_staff_at_width, render_staff_svg};

/// Render visible-window PitchRoll SVG (`02 §2.2`: only draws visible measures to keep frame times fast).
#[expect(
    clippy::too_many_arguments,
    reason = "the pitch-roll renderer mirrors the score view options contract"
)]
pub fn render_pitch_roll_svg(
    notes: &[ScoreNote],
    meter: Meter,
    pickup_ticks: u64,
    key_sig: KeySignature,
    show_note_names: bool,
    selected_event_id: Option<&str>,
    visible_tick_range: (u64, u64),
    width: usize,
    height: usize,
) -> String {
    render_pitch_roll_svg_with_playhead(
        notes,
        meter,
        pickup_ticks,
        key_sig,
        show_note_names,
        selected_event_id,
        visible_tick_range,
        width,
        height,
        None,
    )
}

/// Render visible-window PitchRoll SVG with an optional single-layer playhead cursor line (`02 §2.2`).
#[expect(
    clippy::too_many_arguments,
    reason = "the pitch-roll renderer mirrors the score view options contract"
)]
pub fn render_pitch_roll_svg_with_playhead(
    notes: &[ScoreNote],
    meter: Meter,
    pickup_ticks: u64,
    key_sig: KeySignature,
    show_note_names: bool,
    selected_event_id: Option<&str>,
    visible_tick_range: (u64, u64),
    width: usize,
    height: usize,
    playhead_tick: Option<u64>,
) -> String {
    render_pitch_roll_selection(
        notes,
        meter,
        pickup_ticks,
        key_sig,
        show_note_names,
        |id| selected_event_id == Some(id),
        visible_tick_range,
        width,
        height,
        playhead_tick,
    )
}

/// Draw a single note or a contiguous editor selection using the same geometry.
#[expect(
    clippy::too_many_arguments,
    reason = "matches the existing pitch roll view and playhead parameters"
)]
pub fn render_pitch_roll_selection(
    notes: &[ScoreNote],
    meter: Meter,
    pickup_ticks: u64,
    key_sig: KeySignature,
    show_note_names: bool,
    selected: impl Fn(&str) -> bool,
    visible_tick_range: (u64, u64),
    width: usize,
    height: usize,
    playhead_tick: Option<u64>,
) -> String {
    let (v_start, v_end) = visible_tick_range;
    let span = v_end.saturating_sub(v_start).max(meter.bar_ticks()) as f64;
    let min_p = notes
        .iter()
        .map(|n| n.pitch)
        .min()
        .unwrap_or(55)
        .saturating_sub(4);
    let max_p = notes
        .iter()
        .map(|n| n.pitch)
        .max()
        .unwrap_or(76)
        .saturating_add(4)
        .max(min_p + 12);
    let pitch_span = f64::from(max_p - min_p).max(12.0);
    let row_h = (height.saturating_sub(24) as f64) / pitch_span;

    let mut svg = String::with_capacity(4096);
    let _ = writeln!(
        svg,
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" width="{width}" height="{height}" data-view="pitch_roll">"##
    );
    let _ = writeln!(
        svg,
        r##"<rect x="0" y="0" width="{width}" height="{height}" fill="#f8fafc"/>"##
    );

    // Draw vertical bar lines inside visible range
    let bar_ticks = meter.bar_ticks();
    let mut b_tick = if pickup_ticks > 0 && v_start < pickup_ticks {
        pickup_ticks
    } else {
        let rel = v_start.saturating_sub(pickup_ticks);
        pickup_ticks + (rel.div_ceil(bar_ticks)) * bar_ticks
    };
    while b_tick <= v_end {
        let x = ((b_tick - v_start) as f64 / span) * (width as f64);
        let _ = writeln!(
            svg,
            r##"<line x1="{x:.1}" y1="0" x2="{x:.1}" y2="{height}" stroke="#cbd5e1" stroke-width="1"/>"##
        );
        b_tick += bar_ticks;
    }

    // Draw ONLY visible notes (`02 §2.2`)
    for n in notes {
        let n_end = n.onset_tick + n.duration_tick;
        if n_end <= v_start || n.onset_tick >= v_end {
            continue;
        }
        let x0 = ((n.onset_tick.saturating_sub(v_start)) as f64 / span) * (width as f64);
        let x1 = (((n_end.min(v_end)).saturating_sub(v_start)) as f64 / span) * (width as f64);
        let bw = (x1 - x0).max(8.0); // expanded minimum hit width (`03 §2.1`)
        let y = 12.0 + f64::from(max_p.saturating_sub(n.pitch)) * row_h;
        let is_selected = selected(&n.event_id);
        let has_doubt = !n.doubt_reasons.is_empty() && !n.confirmed_doubt;
        let fill = if is_selected {
            "#6d28d9" // purple selected (`03 §2.1`)
        } else if has_doubt {
            "#d97706" // orange doubt cue
        } else {
            "#247265"
        };
        let _ = writeln!(
            svg,
            r##"<rect x="{x0:.1}" y="{y:.1}" width="{bw:.1}" height="{:.1}" rx="4" fill="{fill}" data-event-id="{}"/>"##,
            (row_h * 0.82).max(10.0),
            xml_escape(&n.event_id)
        );
        if show_note_names {
            let label = key_sig.spell_pitch(n.pitch);
            let est_w = (label.len() as f64) * 6.2 + 6.0;
            if bw >= est_w {
                let _ = writeln!(
                    svg,
                    r##"<text x="{:.1}" y="{:.1}" font-family="sans-serif" font-size="10" fill="#ffffff">{}</text>"##,
                    x0 + 4.0,
                    y + (row_h * 0.62).max(9.0),
                    xml_escape(&label)
                );
            } else if is_selected || bw >= 10.0 {
                // Narrow note bar: place dark label above bar so it stays readable against #f8fafc
                let ty = (y - 2.0).max(9.0);
                let _ = writeln!(
                    svg,
                    r##"<text x="{:.1}" y="{ty:.1}" font-family="sans-serif" font-size="9" font-weight="600" fill="#334155">{}</text>"##,
                    x0,
                    xml_escape(&label)
                );
            }
        }
    }

    if let Some(tick) = playhead_tick {
        if tick >= v_start && tick <= v_end {
            let px = ((tick - v_start) as f64 / span) * (width as f64);
            let _ = writeln!(
                svg,
                r##"<line id="playhead" x1="{px:.1}" y1="0" x2="{px:.1}" y2="{height}" stroke="#dc2626" stroke-width="2" pointer-events="none"/>"##
            );
        }
    }

    let _ = writeln!(svg, "</svg>");
    svg
}

fn midi_to_diatonic_step(midi: u8, prefer_flats: bool) -> i32 {
    const SHARP_STEPS: [i32; 12] = [0, 0, 1, 1, 2, 3, 3, 4, 4, 5, 5, 6];
    const FLAT_STEPS: [i32; 12] = [0, 1, 1, 2, 2, 3, 4, 4, 5, 5, 6, 6];
    let oct = i32::from(midi) / 12 - 1;
    let pc = (midi % 12) as usize;
    oct * 7
        + if prefer_flats {
            FLAT_STEPS[pc]
        } else {
            SHARP_STEPS[pc]
        }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
