#![forbid(unsafe_code)]
#![expect(
    clippy::cast_precision_loss,
    reason = "SVG timeline geometry operates on bounded musical ticks and track counts well below 2^52."
)]

//! Multi-track arrangement timeline SVG renderer showing Melody + Chords + every backing track lane.

use std::fmt::Write as _;

use humfolio_core::{Arrangement, Locale, Melody, TrackRole};

/// Render a clean multi-track arrangement timeline SVG (`Melody` + chord headers + backing tracks).
pub fn render_arrangement_timeline_svg(
    melody: &Melody,
    arrangement: &Arrangement,
    playhead_tick: Option<u64>,
    selected_bar: u32,
    pinned_bars: &[u32],
    locale: Locale,
) -> String {
    let is_zh = locale == Locale::Zh;
    let total_ticks = timeline_ticks(melody, arrangement);
    let label_w = 112.0_f64;
    let grid_w = 780.0_f64;
    let width = label_w + grid_w + 16.0;
    let header_h = 28.0_f64;
    let lane_h = 24.0_f64;
    let lane_gap = 3.0_f64;
    let backing_tracks: Vec<_> = arrangement
        .tracks
        .iter()
        .filter(|t| t.role.is_backing())
        .collect();
    let lane_count = 1 + backing_tracks.len();
    let height = header_h + (lane_count as f64) * (lane_h + lane_gap) + 8.0;

    let mut svg = String::with_capacity(4096);
    let _ = writeln!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width:.0} {height:.0}" width="{width:.0}" height="{height:.0}" role="img" aria-label="Arrangement Timeline">"#
    );
    let _ = writeln!(
        svg,
        r##"<rect x="0" y="0" width="{width:.0}" height="{height:.0}" rx="8" fill="#f8fafc" stroke="#e2e8f0"/>"##
    );

    let x_for_tick = |tick: u64| -> f64 {
        let ratio = (tick as f64 / total_ticks as f64).clamp(0.0, 1.0);
        label_w + ratio * grid_w
    };

    // Bar columns & chord labels
    for slot in &arrangement.chords {
        let x0 = x_for_tick(slot.onset_tick);
        let x1 = x_for_tick(slot.onset_tick + slot.duration_tick);
        let bw = (x1 - x0).max(1.0);
        let is_sel = slot.bar_index == selected_bar;
        let is_pin = pinned_bars.contains(&slot.bar_index);
        if is_sel {
            let _ = writeln!(
                svg,
                r#"<rect x="{x0:.1}" y="4" width="{bw:.1}" height="{h:.1}" fill="rgba(109,40,217,0.08)"/>"#,
                h = height - 8.0
            );
        } else if is_pin {
            let _ = writeln!(
                svg,
                r#"<rect x="{x0:.1}" y="4" width="{bw:.1}" height="{h:.1}" fill="rgba(245,158,11,0.10)"/>"#,
                h = height - 8.0
            );
        }
        let _ = writeln!(
            svg,
            r##"<line x1="{x0:.1}" y1="4" x2="{x0:.1}" y2="{y2:.1}" stroke="#cbd5e1" stroke-width="1"/>"##,
            y2 = height - 8.0
        );
        if bw < 38.0 {
            continue;
        }
        let chord_txt = xml_escape(&slot.chord.display_name(false));
        let pin_tag = if is_pin { " *" } else { "" };
        let _ = writeln!(
            svg,
            r##"<text x="{tx:.1}" y="12" font-size="9.5" fill="#64748b">{b}{pin_tag}</text>"##,
            tx = x0 + 4.0,
            b = slot.bar_index
        );
        let _ = writeln!(
            svg,
            r##"<text x="{tx:.1}" y="23" font-size="10.5" font-weight="700" fill="#183b53">{chord_txt}</text>"##,
            tx = x0 + 4.0
        );
    }

    // Lane 0: Locked Lead Melody
    let y0 = header_h;
    draw_lane_bg(&mut svg, label_w, grid_w, y0, lane_h, "#ffffff");
    let mel_label = if is_zh { "主旋律" } else { "Melody" };
    let _ = writeln!(
        svg,
        r##"<text x="10" y="{ty:.1}" font-size="10.5" font-weight="700" fill="#6d28d9">{mel_label}</text>"##,
        ty = y0 + lane_h * 0.68
    );
    let (min_mp, max_mp) = pitch_bounds(melody.notes().iter().map(|n| n.pitch), 55, 76);
    for n in melody.notes() {
        let nx = x_for_tick(n.onset_tick);
        let nw = (x_for_tick(n.onset_tick + n.duration_tick) - nx).max(3.0);
        let ny = note_y(y0, lane_h, n.pitch, min_mp, max_mp);
        let _ = writeln!(
            svg,
            r##"<rect x="{nx:.1}" y="{ny:.1}" width="{nw:.1}" height="5" rx="2" fill="#6d28d9"/>"##
        );
    }

    // Backing track lanes
    for (idx, tr) in backing_tracks.iter().enumerate() {
        let ly = header_h + ((idx + 1) as f64) * (lane_h + lane_gap);
        draw_lane_bg(
            &mut svg,
            label_w,
            grid_w,
            ly,
            lane_h,
            if tr.muted { "#f1f5f9" } else { "#ffffff" },
        );
        let color = track_color(tr.role);
        let text_color = if tr.muted { "#94a3b8" } else { "#18222f" };
        let label = xml_escape(&format!(
            "{}{}",
            track_short_name(tr.role, &tr.name, locale),
            if tr.muted { " [M]" } else { "" }
        ));
        let _ = writeln!(
            svg,
            r#"<text x="10" y="{ty:.1}" font-size="10.5" font-weight="600" fill="{text_color}">{label}</text>"#,
            ty = ly + lane_h * 0.68
        );
        let opacity = if tr.muted { "0.28" } else { "0.90" };
        if tr.role == TrackRole::Drums {
            for ev in &tr.events {
                let ex = x_for_tick(ev.onset_tick);
                let ew = (x_for_tick(ev.onset_tick + ev.duration_tick) - ex).clamp(2.5, 8.0);
                let row = match ev.pitch {
                    36 => ly + lane_h - 6.0,
                    45 | 47 | 50 => ly + lane_h * 0.62,
                    37..=39 => ly + lane_h * 0.44,
                    _ => ly + 3.0,
                };
                let _ = writeln!(
                    svg,
                    r#"<rect x="{ex:.1}" y="{row:.1}" width="{ew:.1}" height="3.5" rx="1" fill="{color}" opacity="{opacity}"/>"#
                );
            }
        } else {
            let (lo, hi) = pitch_bounds(tr.events.iter().map(|e| e.pitch), 36, 72);
            for ev in &tr.events {
                let ex = x_for_tick(ev.onset_tick);
                let ew = (x_for_tick(ev.onset_tick + ev.duration_tick) - ex).max(2.5);
                let ey = note_y(ly, lane_h, ev.pitch, lo, hi);
                let _ = writeln!(
                    svg,
                    r#"<rect x="{ex:.1}" y="{ey:.1}" width="{ew:.1}" height="4" rx="1.5" fill="{color}" opacity="{opacity}"/>"#
                );
            }
        }
    }

    // Playhead line
    if let Some(tick) = playhead_tick {
        let px = x_for_tick(tick);
        let _ = writeln!(
            svg,
            r##"<line id="arrange-playhead" x1="{px:.1}" y1="4" x2="{px:.1}" y2="{y2:.1}" stroke="#dc2626" stroke-width="2"/>"##,
            y2 = height - 8.0
        );
    }

    svg.push_str("</svg>");
    svg
}

fn draw_lane_bg(svg: &mut String, label_w: f64, grid_w: f64, y: f64, h: f64, fill: &str) {
    let _ = writeln!(
        svg,
        r##"<rect x="{label_w:.1}" y="{y:.1}" width="{grid_w:.1}" height="{h:.1}" rx="4" fill="{fill}" stroke="#e2e8f0" stroke-width="1"/>"##
    );
}

fn pitch_bounds(iter: impl Iterator<Item = u8>, fallback_lo: u8, fallback_hi: u8) -> (u8, u8) {
    let mut lo = u8::MAX;
    let mut hi = 0u8;
    for p in iter {
        lo = lo.min(p);
        hi = hi.max(p);
    }
    if lo > hi {
        (fallback_lo, fallback_hi)
    } else if hi - lo < 6 {
        (lo.saturating_sub(3), hi.saturating_add(3))
    } else {
        (lo, hi)
    }
}

fn note_y(lane_y: f64, lane_h: f64, pitch: u8, lo: u8, hi: u8) -> f64 {
    let span = f64::from(hi.saturating_sub(lo)).max(1.0);
    let norm = (f64::from(pitch.saturating_sub(lo)) / span).clamp(0.0, 1.0);
    let usable = (lane_h - 8.0).max(4.0);
    lane_y + 2.0 + (1.0 - norm) * usable
}

fn track_color(role: TrackRole) -> &'static str {
    match role {
        TrackRole::MelodyGuide => "#6d28d9",
        TrackRole::Piano => "#247265",
        TrackRole::Keyboard => "#0284c7",
        TrackRole::Guitar => "#b45309",
        TrackRole::Strings => "#7c3aed",
        TrackRole::Pad => "#0f766e",
        TrackRole::Pluck => "#d97706",
        TrackRole::Bass => "#1e3a8a",
        TrackRole::Drums => "#be123c",
    }
}

fn track_short_name(role: TrackRole, fallback: &str, locale: Locale) -> &str {
    if locale != Locale::Zh {
        return fallback;
    }
    match role {
        TrackRole::MelodyGuide => "主旋律",
        TrackRole::Piano => "钢琴",
        TrackRole::Keyboard => "电钢键盘",
        TrackRole::Guitar => "吉他",
        TrackRole::Strings => "弦乐",
        TrackRole::Pad => "氛围铺底",
        TrackRole::Pluck => "竖琴点缀",
        TrackRole::Bass => "贝斯",
        TrackRole::Drums => "鼓组",
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn timeline_ticks(melody: &Melody, arrangement: &Arrangement) -> u64 {
    let bar_ticks = melody.meter().bar_ticks().max(1);
    arrangement
        .chords
        .last()
        .map_or(bar_ticks, |c| c.onset_tick + c.duration_tick)
        .max(melody.end_tick())
        .max(bar_ticks)
}
