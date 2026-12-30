#![forbid(unsafe_code)]

//! Single-source vector SVG rendering for Staff (printing/PDF + Staff view) and PitchRoll view (`02 §7.5 / T-U03`).

use std::fmt::Write as _;

use humfolio_core::{
    build_measure_layout, ChordSlot, KeySignature, MeasureItem, Melody, Meter, Result, ScoreNote,
    TICKS_PER_QUARTER,
};

/// Render standard 5-line Staff SVG (always used for printing & PDF regardless of active UI view, `I-08 / T-U03`).
pub fn render_staff_svg(
    melody: &Melody,
    chords: Option<&[ChordSlot]>,
    title: &str,
    bars_per_system: usize,
) -> Result<String> {
    let layout = build_measure_layout(melody.notes(), melody.meter(), melody.pickup_ticks())?;
    let bars_per_row = bars_per_system.max(1);
    let system_count = layout.len().div_ceil(bars_per_row).max(1);

    let width = 820usize;
    let margin_x = 44usize;
    let header_h = 84usize;
    let system_h = 128usize;
    let height = header_h + system_count * system_h + 36;
    let usable_w = (width - margin_x * 2) as f64;
    let prefer_flats = melody.key_sig().fifths < 0;

    let mut svg = String::with_capacity(8192);
    let _ = writeln!(
        svg,
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" width="{width}" height="{height}" data-view="staff">"##
    );
    let _ = writeln!(
        svg,
        r##"<rect x="0" y="0" width="{width}" height="{height}" fill="#ffffff"/>"##
    );
    // Title & metadata header (escaped XML text; NO editor buttons or navigation chrome)
    let _ = writeln!(
        svg,
        r##"<text x="{}" y="38" text-anchor="middle" font-family="sans-serif" font-size="22" font-weight="700" fill="#18222f">{}</text>"##,
        width / 2,
        xml_escape(title)
    );
    let _ = writeln!(
        svg,
        r##"<text x="{}" y="62" text-anchor="middle" font-family="sans-serif" font-size="12" fill="#4b5563">{}/{} · {} BPM · v{}</text>"##,
        width / 2,
        melody.meter().beats_per_bar(),
        melody.meter().beat_unit(),
        melody.bpm(),
        melody.version_no()
    );

    let bar_ticks = melody.meter().bar_ticks() as f64;

    for (sys_idx, row_bars) in layout.chunks(bars_per_row).enumerate() {
        let top_y = (header_h + sys_idx * system_h + 34) as f64;
        let line_gap = 9.0f64;
        // Draw 5 staff lines (top=F5, ..., bottom=E4)
        for line in 0..5 {
            let y = top_y + (line as f64) * line_gap;
            let _ = writeln!(
                svg,
                r##"<line x1="{margin_x}" y1="{y:.1}" x2="{}" y2="{y:.1}" stroke="#1f2937" stroke-width="1"/>"##,
                width - margin_x
            );
        }
        // Left clef + key/time badge
        let _ = writeln!(
            svg,
            r##"<line x1="{margin_x}" y1="{top_y:.1}" x2="{margin_x}" y2="{:.1}" stroke="#111827" stroke-width="2"/>"##,
            top_y + 4.0 * line_gap
        );
        let _ = writeln!(
            svg,
            r##"<text x="{}" y="{:.1}" font-family="serif" font-size="28" fill="#111827">G</text>"##,
            margin_x + 6,
            top_y + 3.4 * line_gap
        );
        if sys_idx == 0 {
            let _ = writeln!(
                svg,
                r##"<text x="{}" y="{:.1}" font-family="sans-serif" font-size="13" font-weight="700" fill="#111827">{}</text>"##,
                margin_x + 30,
                top_y + 1.6 * line_gap,
                melody.meter().beats_per_bar()
            );
            let _ = writeln!(
                svg,
                r##"<text x="{}" y="{:.1}" font-family="sans-serif" font-size="13" font-weight="700" fill="#111827">{}</text>"##,
                margin_x + 30,
                top_y + 3.6 * line_gap,
                melody.meter().beat_unit()
            );
        }

        let content_x0 = (margin_x + 48) as f64;
        let bar_w = (usable_w - 48.0) / (row_bars.len().max(1) as f64);

        for (col, (bar_no, items)) in row_bars.iter().enumerate() {
            let bx = content_x0 + (col as f64) * bar_w;
            let bar_end_x = bx + bar_w;

            // Optional chord symbol above measure
            if let Some(ch_list) = chords {
                if let Some(slot) = ch_list.iter().find(|c| c.bar_index == *bar_no) {
                    let _ = writeln!(
                        svg,
                        r##"<text x="{:.1}" y="{:.1}" font-family="sans-serif" font-size="12" font-weight="700" fill="#247265">{}</text>"##,
                        bx + 8.0,
                        top_y - 12.0,
                        xml_escape(&slot.chord.display_name(prefer_flats))
                    );
                }
            }

            // Measure barline on right
            let is_final = sys_idx + 1 == system_count && col + 1 == row_bars.len();
            let _ = writeln!(
                svg,
                r##"<line x1="{bar_end_x:.1}" y1="{top_y:.1}" x2="{bar_end_x:.1}" y2="{:.1}" stroke="#111827" stroke-width="{}"/>"##,
                top_y + 4.0 * line_gap,
                if is_final { "2.5" } else { "1" }
            );

            let bar_cap = if *bar_no == 0 {
                melody.pickup_ticks().max(1) as f64
            } else {
                bar_ticks
            };

            for item in items {
                match item {
                    MeasureItem::Note(frag) => {
                        let frac = frag.onset_in_bar as f64 / bar_cap;
                        let nx = bx + 14.0 + frac * (bar_w - 28.0);
                        let step = midi_to_diatonic_step(frag.pitch, prefer_flats);
                        // E4 (diatonic step 30) sits on bottom line (`top_y + 4 * line_gap`)
                        let ny = top_y + 4.0 * line_gap - ((step - 30) as f64) * (line_gap / 2.0);
                        let hollow = frag.duration_tick >= TICKS_PER_QUARTER * 2;
                        let fill = if hollow { "#ffffff" } else { "#111827" };

                        // Ledger lines below E4 (C4 = step 28) or above F5 (A5 = step 40)
                        if step <= 28 {
                            let mut l_step = 28;
                            while l_step >= step {
                                let ly = top_y + 4.0 * line_gap
                                    - ((l_step - 30) as f64) * (line_gap / 2.0);
                                let _ = writeln!(
                                    svg,
                                    r##"<line x1="{:.1}" y1="{ly:.1}" x2="{:.1}" y2="{ly:.1}" stroke="#111827" stroke-width="1"/>"##,
                                    nx - 8.5,
                                    nx + 8.5
                                );
                                l_step -= 2;
                            }
                        } else if step >= 40 {
                            let mut l_step = 40;
                            while l_step <= step {
                                let ly = top_y + 4.0 * line_gap
                                    - ((l_step - 30) as f64) * (line_gap / 2.0);
                                let _ = writeln!(
                                    svg,
                                    r##"<line x1="{:.1}" y1="{ly:.1}" x2="{:.1}" y2="{ly:.1}" stroke="#111827" stroke-width="1"/>"##,
                                    nx - 8.5,
                                    nx + 8.5
                                );
                                l_step += 2;
                            }
                        }

                        // Accidental glyph if sharp/flat
                        let spelled = melody.key_sig().spell_pitch(frag.pitch);
                        if spelled.contains('#') || spelled.contains('b') {
                            let acc = if spelled.contains('#') { "#" } else { "b" };
                            let _ = writeln!(
                                svg,
                                r##"<text x="{:.1}" y="{:.1}" font-family="sans-serif" font-size="11" fill="#111827">{acc}</text>"##,
                                nx - 13.0,
                                ny + 4.0
                            );
                        }

                        // Notehead tagged with canonical `eventId`
                        let _ = writeln!(
                            svg,
                            r##"<ellipse cx="{nx:.1}" cy="{ny:.1}" rx="5.2" ry="3.8" fill="{fill}" stroke="#111827" stroke-width="1.3" data-event-id="{}"/>"##,
                            xml_escape(&frag.event_id)
                        );

                        // Stem (except whole notes >= 1920 ticks)
                        if frag.duration_tick < TICKS_PER_QUARTER * 4 {
                            let stem_down = step >= 34; // B4 and above stem down
                            let (sx, sy2) = if stem_down {
                                (nx - 4.8, ny + 26.0)
                            } else {
                                (nx + 4.8, ny - 26.0)
                            };
                            let _ = writeln!(
                                svg,
                                r##"<line x1="{sx:.1}" y1="{ny:.1}" x2="{sx:.1}" y2="{sy2:.1}" stroke="#111827" stroke-width="1.2"/>"##
                            );
                            // Eighth / sixteenth flag
                            if frag.duration_tick < TICKS_PER_QUARTER {
                                let dir = if stem_down { -6.0 } else { 6.0 };
                                let _ = writeln!(
                                    svg,
                                    r##"<path d="M{sx:.1},{sy2:.1} q6,{dir:.1} 4,{:.1}" fill="none" stroke="#111827" stroke-width="1.4"/>"##,
                                    dir * 1.6
                                );
                            }
                        }

                        // Explicit tie arc (supports cross-bar and cross-system ties cleanly!)
                        if frag.tie_start {
                            let tx2 = (nx + 24.0).min(bar_end_x + 8.0);
                            let _ = writeln!(
                                svg,
                                r##"<path d="M{:.1},{:.1} Q{:.1},{:.1} {tx2:.1},{:.1}" fill="none" stroke="#183b53" stroke-width="1.4" data-tie="start"/>"##,
                                nx + 4.0,
                                ny + 5.0,
                                (nx + tx2) * 0.5,
                                ny + 13.0,
                                ny + 5.0
                            );
                        }
                        if frag.tie_stop {
                            let tx1 = (nx - 16.0).max(bx - 4.0);
                            let _ = writeln!(
                                svg,
                                r##"<path d="M{tx1:.1},{:.1} Q{:.1},{:.1} {:.1},{:.1}" fill="none" stroke="#183b53" stroke-width="1.4" data-tie="stop"/>"##,
                                ny + 5.0,
                                (tx1 + nx) * 0.5,
                                ny + 13.0,
                                nx - 4.0,
                                ny + 5.0
                            );
                        }
                    }
                    MeasureItem::Rest {
                        onset_in_bar,
                        duration_tick,
                        ..
                    } => {
                        let frac = *onset_in_bar as f64 / bar_cap;
                        let rx = bx + 14.0 + frac * (bar_w - 28.0);
                        let ry = top_y + 2.0 * line_gap;
                        let h = if *duration_tick >= TICKS_PER_QUARTER * 2 {
                            4.0
                        } else {
                            8.0
                        };
                        let _ = writeln!(
                            svg,
                            r##"<rect x="{rx:.1}" y="{:.1}" width="7" height="{h:.1}" rx="1.5" fill="#6b7280"/>"##,
                            ry - h / 2.0
                        );
                    }
                }
            }
        }
    }

    let _ = writeln!(svg, "</svg>");
    Ok(svg)
}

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
    let row_h = (height as f64 - 24.0) / pitch_span;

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
