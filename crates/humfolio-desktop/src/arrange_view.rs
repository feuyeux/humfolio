#![forbid(unsafe_code)]

//! Step 3 (`Arrange`) view: one-screen 2-column orchestration studio with 8 rich style presets,
//! free multi-instrument band selection, per-track timbre & solo/mute/gain mixer, distinct
//! variation generator, direct chord editing, and always-visible vocal alignment / SF2 / favorites.

use std::time::{SystemTime, UNIX_EPOCH};

use dioxus::prelude::*;
use humfolio_audio::AuditionSource;
use humfolio_core::{
    ArrangeDensity, HarmonyFlavor, LeadTimbre, Locale, PlaybackMode, Style, TrackRole, TrackTimbre,
};
use humfolio_desktop::{AppController, StepPage};

use crate::arrange_labels::{
    density_code, density_from_code, density_label, format_chord_preview, harmony_code,
    harmony_from_code, harmony_label, lead_code, lead_from_code, lead_label, role_color,
    role_label, style_label, timbre_label,
};
use crate::views::{go, icon, playback, report, UiSnapshot};

pub fn render_arrange_step(
    mut ctrl: Signal<AppController>,
    mut status_msg: Signal<String>,
    mut show_tap_beat: Signal<bool>,
    mut show_staff_in_arrange: Signal<bool>,
    ui: &UiSnapshot,
) -> Element {
    let cat = &ui.cat;
    let locale = cat.locale;
    let is_zh = locale == Locale::Zh;
    let ready = ui.active_arrangement_id.is_some();
    let style = ui.active_style;
    let density = ui.arrange_density;
    let harmony = ui.harmony_flavor;
    let timeline_ticks = ui.timeline_ticks;

    let selected_bar = ui.selected_bar;
    let selected_slot = ui.chords.iter().find(|s| s.bar_index == selected_bar);
    let selected_alt_label = selected_slot
        .and_then(|s| s.alternative)
        .map(|c| c.display_name(false));
    let selected_bar_pinned = ui.pinned_bars.contains(&selected_bar);
    let playback_mode = ui.playback_mode;
    let has_reliable_beat_map = ui.has_reliable_beat_map;
    let can_vocal_mix =
        has_reliable_beat_map && playback_mode == PlaybackMode::FollowVocal && ui.has_vocal_clip;
    let sf2_text = if ui.sf2_label.is_empty() {
        if is_zh {
            "内置多音色合成器".to_string()
        } else {
            "Built-in Synth".to_string()
        }
    } else if is_zh {
        format!("SF2：{}", ui.sf2_label)
    } else {
        format!("SF2: {}", ui.sf2_label)
    };
    let use_staff = *show_staff_in_arrange.read();
    let active_svg = if use_staff {
        &ui.arrange_staff_svg
    } else {
        &ui.arrange_timeline_svg
    };
    let band_summary: String = ui
        .selected_instrumentation
        .iter()
        .map(|s| role_label(s.role, locale))
        .collect::<Vec<_>>()
        .join(" · ");
    let chords_summary = format_chord_preview(&ui.chords);
    let backing_tracks: Vec<_> = ui
        .active_tracks
        .iter()
        .filter(|t| t.role.is_backing())
        .cloned()
        .collect();
    let active_backing_count = backing_tracks.len();

    let params_row = rsx! {
        div { class: "params-bar",
            label { if is_zh { "主旋律乐器" } else { "Lead" }
                select {
                    aria_label: "Lead Melody Instrument",
                    value: lead_code(ui.lead_timbre),
                    onchange: move |ev| {
                        let next = lead_from_code(&ev.value());
                        report(status_msg, ctrl.write().set_lead_timbre(next), locale);
                    },
                    for lt in LeadTimbre::ALL {
                        option {
                            value: lead_code(lt),
                            selected: lt == ui.lead_timbre,
                            "{lead_label(lt, locale)}"
                        }
                    }
                }
            }
            label { if is_zh { "伴奏层次" } else { "Density" }
                select {
                    aria_label: "Arrangement Density",
                    value: density_code(ui.arrange_density),
                    onchange: move |ev| {
                        let next = density_from_code(&ev.value());
                        let mut c = ctrl.write();
                        if ready {
                            report(status_msg,c.start_arrange_async(style,now_millis(),None,next,harmony),locale);
                        }else{c.arrange_density=next;}
                    },
                    for d in ArrangeDensity::ALL {
                        option {
                            value: density_code(d),
                            selected: d == ui.arrange_density,
                            "{density_label(d, locale)}"
                        }
                    }
                }
            }
            label { if is_zh { "和声色彩" } else { "Harmony" }
                select {
                    aria_label: "Harmony Flavor",
                    value: harmony_code(ui.harmony_flavor),
                    onchange: move |ev| {
                        let next = harmony_from_code(&ev.value());
                        if ready {
                            report(status_msg,ctrl.write().start_arrange_async(style,now_millis(),None,density,next),locale);
                        }else{ctrl.write().harmony_flavor=next;}
                    },
                    for h in HarmonyFlavor::ALL {
                        option {
                            value: harmony_code(h),
                            selected: h == ui.harmony_flavor,
                            "{harmony_label(h, locale)}"
                        }
                    }
                }
            }
        }
    };

    let band_picker = rsx! {
        div { class: "band-section",
            div { class: "row-between",
                span { class: "section-title",
                    if is_zh { "自由配器（点击增减）" } else { "Backing instruments" }
                }
                span { class: "muted",
                    if is_zh { "已选 {ui.selected_instrumentation.len()} 件" } else { "{ui.selected_instrumentation.len()} active" }
                }
            }
            div { class: "band-grid",
                for role in TrackRole::ALL_BACKING {
                    {
                        let enabled = ui.selected_instrumentation.iter().any(|s| s.role == role);
                        let is_last = enabled && ui.selected_instrumentation.len() <= 1;
                        let dot_color = role_color(role);
                        let rlabel = role_label(role, locale);
                        rsx! {
                            button {
                                class: if enabled { "inst-chip active" } else { "inst-chip" },
                                aria_pressed: enabled,
                                disabled: is_last,
                                onclick: move |_| {
                                    match ctrl.write().toggle_backing_instrument(role) {
                                        Ok(Some(_)) => status_msg.set(if is_zh {
                                            if enabled {
                                                format!("已移除「{rlabel}」轨（和弦保留不变）")
                                            } else {
                                                format!("已加入「{rlabel}」轨（自动匹配当前和弦）")
                                            }
                                        } else if enabled {
                                            format!("Removed {rlabel} track")
                                        } else {
                                            format!("Added {rlabel} track")
                                        }),
                                        Ok(None) => {}
                                        Err(e) => status_msg.set(format!("{e}")),
                                    }
                                },
                                span { class: "track-dot", style: "background: {dot_color};" }
                                "{rlabel}"
                                if enabled { span { class: "chip-mark", "✓" } }
                            }
                        }
                    }
                }
            }
        }
    };

    rsx! {
        section {
            div { class: "workspace-header",
                if ready {
                    h1 { if is_zh { "听听编曲" } else { "Review your arrangement" } }
                    p { class: "subtitle",
                        "{style_label(style, locale)} · "
                        span { class: "var-badge",
                            if is_zh { "方案 #{ui.variation_counter}" } else { "Var #{ui.variation_counter}" }
                        }
                        " · {band_summary} · "
                        if is_zh { "主旋律：{lead_label(ui.lead_timbre, locale)}" } else { "{lead_label(ui.lead_timbre, locale)} lead" }
                    }
                } else {
                    h1 { if is_zh { "自由配器与风格" } else { "Choose style & instruments" } }
                    p { class: "subtitle",
                        if is_zh { "选一种风格预设，再自由增减任意伴奏乐器、音色与和声色彩。" }
                        else { "Pick a style preset, then freely customize instruments, timbres, and harmony." }
                    }
                }
            }

            if !ready {
                div { class: "instruments",
                    div { class: "choices",
                        for st in Style::ALL {
                            {
                                let (symbol, zh, en) = style_card_meta(st);
                                rsx! {
                                    button { class: "choice", aria_pressed: st == style,
                                        onclick: move |_| {
                                            report(status_msg, ctrl.write().select_style_preset(st, now_millis()), locale);
                                        },
                                        {icon(symbol)}
                                        strong { "{style_label(st, locale)}" }
                                        span { if is_zh { "{zh}" } else { "{en}" } }
                                        if st == style { i { {icon("check")} } }
                                    }
                                }
                            }
                        }
                    }
                    div { class: "panel studio-panel",
                        {params_row}
                        {band_picker}
                        div { class: "pre-timbre-grid",
                            for spec in ui.selected_instrumentation.iter() {
                                {
                                    let role = spec.role;
                                    let cur_timbre = spec.timbre;
                                    let dot = role_color(role);
                                    rsx! {
                                        label { class: "pre-timbre-item",
                                            span { class: "track-dot", style: "background: {dot};" }
                                            span { "{role_label(role, locale)}" }
                                            select {
                                                value: cur_timbre.code(),
                                                onchange: move |ev| {
                                                    if let Some(t) = TrackTimbre::from_code(&ev.value()) {
                                                        report(status_msg, ctrl.write().set_backing_track_timbre(role, t), locale);
                                                    }
                                                },
                                                for opt in TrackTimbre::options_for_role(role) {
                                                    option {
                                                        value: opt.code(),
                                                        selected: *opt == cur_timbre,
                                                        "{timbre_label(*opt, locale)}"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                div { class: "arrange-workspace",
                    // Left column: playback, multi-track timeline / staff, chord strip & utilities
                    div { class: "panel",
                        div { class: "row-between",
                            div { class: "controls", style: "margin: 0;",
                                {playback(ctrl, status_msg, ui, AuditionSource::PianoGuide, if is_zh { "试听整曲" } else { "Play song" })}
                                if ui.has_active_backing {
                                    {playback(ctrl, status_msg, ui, AuditionSource::BackingOnly, if is_zh { "只听伴奏" } else { "Backing" })}
                                }
                                if can_vocal_mix {
                                    {playback(ctrl, status_msg, ui, AuditionSource::VocalWithBacking, if is_zh { "原声与伴奏" } else { "Vocal mix" })}
                                }
                            }
                            div { class: "controls", style: "margin: 0;",
                                button {
                                    class: "listen",
                                    onclick: move |_| {
                                        report(status_msg,ctrl.write().start_arrange_async(style,now_millis(),None,density,harmony),locale);
                                    },
                                    {icon("redo")}
                                    if is_zh { "换个编曲" } else { "New variation" }
                                }
                                button { class: "plain",
                                    onclick: move |_| show_staff_in_arrange.set(!use_staff),
                                    if use_staff {
                                        if is_zh { "多轨视图" } else { "Tracks" }
                                    } else if is_zh {
                                        "五线谱"
                                    } else {
                                        "Staff"
                                    }
                                }
                            }
                        }

                        div { class: "timeline",
                            div { class: "sheet-layer",
                                div { dangerous_inner_html: "{active_svg}" }
                                if !use_staff { crate::cursor::Playhead { range:(0,timeline_ticks), left:112., width:780., total:908. } }
                            }
                        }

                        div { class: "chord-strip",
                            div { class: "row-between",
                                span { class: "muted",
                                    if is_zh { "和弦进行（点小节编辑或固定）：{chords_summary}" }
                                    else { "Chords (click bar to edit or pin): {chords_summary}" }
                                }
                            }
                            div { class: "chord-grid",
                                for slots in ui.chords.chunk_by(|a,b| a.bar_index == b.bar_index) {
                                    {
                                        let b = slots[0].bar_index;
                                        let is_pinned = ui.pinned_bars.contains(&b);
                                        let is_sel = selected_bar == b;
                                        let cname = slots.iter().map(|s| s.chord.display_name(false)).collect::<Vec<_>>().join(" → ");
                                        rsx! {
                                            button {
                                                class: if is_sel { "chord-cell active" } else { "chord-cell" },
                                                onclick: move |_| ctrl.write().selected_bar = b,
                                                if is_zh { "{b}: {cname}" } else { "B{b}: {cname}" }
                                                if is_pinned { " 🔒" }
                                            }
                                        }
                                    }
                                }
                            }
                            div { class: "chord-editor",
                                div { class: "controls", style: "margin: 0;",
                                    strong { class: "muted",
                                        if is_zh { "第 {selected_bar} 小节：" } else { "Bar {selected_bar}:" }
                                    }
                                    button {
                                        disabled: selected_bar_pinned || selected_alt_label.is_none(),
                                        onclick: move |_| match ctrl.write().swap_bar_chord(selected_bar) {
                                            Ok(arr) => {
                                                let cur = arr.chords.iter()
                                                    .find(|c| c.bar_index == selected_bar)
                                                    .map(|c| c.chord.display_name(false))
                                                    .unwrap_or_default();
                                                status_msg.set(if is_zh {
                                                    format!("第 {selected_bar} 小节已切换为 {cur}（其他小节冻结不变）")
                                                } else {
                                                    format!("Bar {selected_bar} swapped to {cur}")
                                                });
                                            }
                                            Err(e) => status_msg.set(format!("{e}")),
                                        },
                                        if let Some(ref alt) = selected_alt_label {
                                            if is_zh { "换备选：{alt}" } else { "Alt: {alt}" }
                                        } else if is_zh {
                                            "无备选"
                                        } else {
                                            "No Alt"
                                        }
                                    }
                                    button {
                                        onclick: move |_| report(status_msg, ctrl.write().toggle_pin_bar(selected_bar), locale),
                                        if selected_bar_pinned {
                                            if is_zh { "取消固定" } else { "Unpin" }
                                        } else if is_zh {
                                            "固定此小节"
                                        } else {
                                            "Pin Bar"
                                        }
                                    }
                                    button {
                                        disabled: selected_bar_pinned,
                                        onclick: move |_| report(status_msg,ctrl.write().start_arrange_async(style,now_millis(),Some(selected_bar),density,harmony),locale),
                                        if is_zh { "仅重配此小节" } else { "Re-arrange Bar" }
                                    }
                                }
                                if !selected_bar_pinned && !ui.chord_palette.is_empty() {
                                    div { class: "chord-palette",
                                        span { class: "muted", if is_zh { "选和弦：" } else { "Pick:" } }
                                        for &cand in ui.chord_palette.iter() {
                                            {
                                                let is_cur = selected_slot.is_some_and(|s| s.chord == cand);
                                                let label = cand.display_name(false);
                                                rsx! {
                                                    button {
                                                        class: if is_cur { "chip active" } else { "chip" },
                                                        onclick: move |_| {
                                                            match ctrl.write().set_bar_chord(selected_bar, cand) {
                                                                Ok(_) => status_msg.set(if is_zh {
                                                                    format!("第 {selected_bar} 小节已设为 {label}")
                                                                } else {
                                                                    format!("Bar {selected_bar} set to {label}")
                                                                }),
                                                                Err(e) => status_msg.set(format!("{e}")),
                                                            }
                                                        },
                                                        "{label}"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        // Always-visible utility strip: vocal alignment, SoundFont, melody versions & favorites
                        div { class: "utility-strip",
                            if ui.has_vocal_clip {
                                button {
                                    onclick: move |_| {
                                        ctrl.write().stop_audio();
                                        show_tap_beat.set(true);
                                    },
                                    if is_zh { "对齐原声" } else { "Align vocal" }
                                }
                                if has_reliable_beat_map {
                                    button {
                                        onclick: move |_| {
                                            let mut c = ctrl.write();
                                            c.stop_audio();
                                            c.playback_mode = if playback_mode == PlaybackMode::SteadyTempo {
                                                PlaybackMode::FollowVocal
                                            } else {
                                                PlaybackMode::SteadyTempo
                                            };
                                        },
                                        if playback_mode == PlaybackMode::FollowVocal {
                                            "{cat.mode_follow_vocal} ⇄"
                                        } else {
                                            "{cat.mode_steady_tempo} ⇄"
                                        }
                                    }
                                }
                            }
                            span { class: "muted", "{sf2_text}" }
                            button {
                                onclick: move |_| {
                                    if let Some(path) = crate::platform_io::pick_sf2_file() {
                                        report(status_msg,ctrl.write().start_soundfont_async(&path),locale);
                                    } else if cfg!(target_os = "ios") {
                                        status_msg.set(if is_zh {
                                            "请先将 .sf2 音色库放入「文件 → Humfolio」目录，或继续使用内置音色".into()
                                        } else {
                                            "Place a .sf2 SoundFont in Files → Humfolio, or keep using the built-in synth".into()
                                        });
                                    }
                                },
                                if is_zh { "加载 .sf2…" } else { "Load .sf2…" }
                            }
                            if !ui.sf2_label.is_empty() {
                                button {
                                    onclick: move |_| {
                                        ctrl.write().clear_sf2_bank();
                                        status_msg.set(if is_zh {
                                            "已恢复内置音色".into()
                                        } else {
                                            "Reverted to built-in synth".into()
                                        });
                                    },
                                    if is_zh { "恢复内置" } else { "Built-in" }
                                }
                            }
                            for (mid, ver) in ui.melody_versions.iter() {
                                {
                                    let mid_click = mid.clone();
                                    let ver_num = *ver;
                                    let is_cur = ui.active_melody_id.as_deref() == Some(mid.as_str());
                                    rsx! {
                                        button {
                                            class: if is_cur { "primary" } else { "" },
                                            onclick: move |_| match ctrl.write().select_melody_version(&mid_click) {
                                                Ok(_) => status_msg.set(if is_zh {
                                                    format!("已切换到主旋律 v{ver_num}")
                                                } else {
                                                    format!("Switched to locked melody v{ver_num}")
                                                }),
                                                Err(e) => status_msg.set(format!("{e}")),
                                            },
                                            "v{ver_num}"
                                        }
                                    }
                                }
                            }
                            button {
                                class: if ui.active_favorited { "fav" } else { "" },
                                onclick: move |_| match ctrl.write().toggle_active_arrangement_favorite() {
                                    Ok(a) => status_msg.set(if is_zh {
                                        if a.favorited { "已收藏当前编曲".into() } else { "已取消收藏".into() }
                                    } else if a.favorited {
                                        "Favorited current arrangement".into()
                                    } else {
                                        "Removed arrangement from favorites".into()
                                    }),
                                    Err(e) => status_msg.set(format!("{e}")),
                                },
                                if ui.active_favorited {
                                    if is_zh { "★ 已收藏" } else { "★ Favorited" }
                                } else if is_zh {
                                    "☆ 收藏此版"
                                } else {
                                    "☆ Favorite"
                                }
                            }
                            for (idx, (aid, st, _seed)) in ui.favorite_arrangements.iter().enumerate() {
                                {
                                    let aid_click = aid.clone();
                                    let is_cur = ui.active_arrangement_id.as_deref() == Some(aid.as_str());
                                    let label = style_label(*st, locale);
                                    rsx! {
                                        button {
                                            class: if is_cur { "fav" } else { "" },
                                            onclick: move |_| match ctrl.write().select_arrangement(&aid_click) {
                                                Ok(_) => status_msg.set(if is_zh {
                                                    format!("已切换到收藏 #{}（{label}）", idx + 1)
                                                } else {
                                                    format!("Switched to Favorite #{} ({label})", idx + 1)
                                                }),
                                                Err(e) => status_msg.set(format!("{e}")),
                                            },
                                            "★ #{idx + 1} ({label})"
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Right column: style presets, params, free band picker & compact single-line mixer
                    div { class: "panel studio-panel",
                        strong { if is_zh { "配器与分轨混音台" } else { "Orchestration & Mixer Studio" } }
                        div { class: "style-pills", style: "margin-top: 6px;",
                            for st in Style::ALL {
                                {
                                    let active = st == style;
                                    rsx! {
                                        button {
                                            class: if active { "chip active" } else { "chip" },
                                            onclick: move |_| {
                                                report(status_msg,ctrl.write().start_arrange_async(st,now_millis(),None,density,harmony),locale);
                                            },
                                            "{style_label(st, locale)}"
                                        }
                                    }
                                }
                            }
                        }

                        {params_row}
                        {band_picker}

                        if !ui.has_active_backing {
                            p { class: "warn-bar",
                                if is_zh { "全部伴奏轨已静音，请取消至少一条伴奏轨的静音再导出。" }
                                else { "All backing tracks are muted; unmute one below to export." }
                            }
                        }

                        div { class: "mixer-panel",
                            for track in backing_tracks.iter() {
                                {
                                    let role = track.role;
                                    let muted = track.muted;
                                    let gain = track.gain_db;
                                    let cur_timbre = track.effective_timbre();
                                    let dot = role_color(role);
                                    let tname = role_label(role, locale);
                                    let is_solo = active_backing_count > 1
                                        && !muted
                                        && backing_tracks.iter().all(|other| other.role == role || other.muted);
                                    let can_remove = active_backing_count > 1;
                                    rsx! {
                                        div { class: "mixer-row",
                                            div { class: "mixer-left",
                                                span { class: "track-dot", style: "background: {dot};" }
                                                strong { class: "mixer-name", "{tname}" }
                                                select {
                                                    class: "mixer-timbre",
                                                    value: cur_timbre.code(),
                                                    onchange: move |ev| {
                                                        if let Some(t) = TrackTimbre::from_code(&ev.value()) {
                                                            match ctrl.write().set_backing_track_timbre(role, t) {
                                                                Ok(_) => status_msg.set(if is_zh {
                                                                    format!("「{tname}」已切换音色：{}", timbre_label(t, locale))
                                                                } else {
                                                                    format!("{tname} timbre: {}", timbre_label(t, locale))
                                                                }),
                                                                Err(e) => status_msg.set(format!("{e}")),
                                                            }
                                                        }
                                                    },
                                                    for opt in TrackTimbre::options_for_role(role) {
                                                        option {
                                                            value: opt.code(),
                                                            selected: *opt == cur_timbre,
                                                            "{timbre_label(*opt, locale)}"
                                                        }
                                                    }
                                                }
                                                span { class: "mixer-gain", "{gain:+.1} dB" }
                                            }
                                            div { class: "mixer-actions",
                                                button {
                                                    class: if is_solo { "primary" } else { "" },
                                                    title: if is_zh { "独奏此轨" } else { "Solo track" },
                                                    disabled: active_backing_count <= 1,
                                                    onclick: move |_| {
                                                        report(status_msg, ctrl.write().toggle_backing_track_solo(role), locale);
                                                    },
                                                    if is_zh { "独奏" } else { "S" }
                                                }
                                                button {
                                                    class: if muted { "danger" } else { "" },
                                                    onclick: move |_| {
                                                        report(status_msg, ctrl.write().toggle_backing_track_mute(role), locale);
                                                    },
                                                    if muted {
                                                        if is_zh { "取消静音" } else { "Unmute" }
                                                    } else if is_zh {
                                                        "静音"
                                                    } else {
                                                        "Mute"
                                                    }
                                                }
                                                button {
                                                    onclick: move |_| {
                                                        report(status_msg, ctrl.write().adjust_backing_track_gain(role, -2.0), locale);
                                                    },
                                                    "-2 dB"
                                                }
                                                button {
                                                    onclick: move |_| {
                                                        report(status_msg, ctrl.write().adjust_backing_track_gain(role, 2.0), locale);
                                                    },
                                                    "+2 dB"
                                                }
                                                button {
                                                    class: "plain",
                                                    disabled: !can_remove,
                                                    title: if is_zh { "移除此乐器轨" } else { "Remove track" },
                                                    onclick: move |_| {
                                                        match ctrl.write().toggle_backing_instrument(role) {
                                                            Ok(_) => status_msg.set(if is_zh {
                                                                format!("已移除「{tname}」轨")
                                                            } else {
                                                                format!("Removed {tname}")
                                                            }),
                                                            Err(e) => status_msg.set(format!("{e}")),
                                                        }
                                                    },
                                                    "×"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            div { class: "workspace-footer",
                button { class: "plain", onclick: move |_| go(ctrl, status_msg, StepPage::Edit),
                    {icon("back")} if is_zh { "修改主旋律" } else { "Edit melody" }
                }
                if ready {
                    button { class: "primary large", onclick: move |_| go(ctrl, status_msg, StepPage::Export),
                        if is_zh { "前往导出" } else { "Continue to export" } {icon("next")}
                    }
                } else {
                    button { class: "primary large",
                        onclick: move |_| {
                            report(status_msg,ctrl.write().start_arrange_async(style,now_millis(),None,density,harmony),locale);
                        },
                        if is_zh { "生成编曲" } else { "Create arrangement" } {icon("next")}
                    }
                }
            }
        }
    }
}

fn style_card_meta(st: Style) -> (&'static str, &'static str, &'static str) {
    match st {
        Style::PianoBallad => ("keys", "钢琴伴奏", "Solo piano"),
        Style::LightPop => ("pop", "电钢 · 贝斯 · 鼓", "Keys · Bass · Drums"),
        Style::AcousticGuitar => ("guitar", "吉他 · 贝斯 · 弦乐", "Guitar · Bass · Strings"),
        Style::WarmStrings => ("strings", "弦乐 · 钢琴 · 贝斯", "Strings · Piano · Bass"),
        Style::CityPop => (
            "citypop",
            "电钢 · 吉他 · 铺底 · 合成贝斯 · 鼓",
            "FM EP · Guitar · Pad · Bass · Drums",
        ),
        Style::JazzLounge => (
            "jazz",
            "钢琴 · 电钢 · 贝斯 · 刷鼓",
            "Piano · Rhodes · Upright · Brush",
        ),
        Style::Cinematic => (
            "cinematic",
            "钢琴 · 弦乐 · 合唱 · 竖琴 · 贝斯",
            "Piano · Strings · Choir · Harp · Bass",
        ),
        Style::LofiChill => (
            "lofi",
            "电钢 · 尼龙吉他 · 铺底 · 钢片琴 · 鼓",
            "Rhodes · Nylon · Pad · Celesta · Drums",
        ),
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
