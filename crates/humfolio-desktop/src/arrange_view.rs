#![forbid(unsafe_code)]

//! Step 3 (`Arrange`) view: free multi-instrument orchestration studio, per-track timbre &
//! solo/mute/gain mixer, guaranteed-distinct variation generator, direct chord editing,
//! vocal+backing alignment, SoundFont loading, and multi-track timeline / staff score view.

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
    let selected_bar = ui.selected_bar;
    let selected_slot = ui.chords.iter().find(|s| s.bar_index == selected_bar);
    let selected_alt_label = selected_slot
        .and_then(|s| s.alternative)
        .map(|c| c.display_name(false));
    let selected_bar_pinned =
        ui.pinned_bars.contains(&selected_bar) || selected_slot.is_some_and(|s| s.fixed);
    let playback_mode = ui.playback_mode;
    let has_reliable_beat_map = ui.has_reliable_beat_map;
    let can_vocal_mix =
        has_reliable_beat_map && playback_mode == PlaybackMode::FollowVocal && ui.has_vocal_clip;
    let sf2_text = if ui.sf2_label.is_empty() {
        if is_zh {
            "内置音色（多音色合成器）".to_string()
        } else {
            "Built-in Multi-Timbre Synth (no .sf2 loaded)".to_string()
        }
    } else if is_zh {
        format!("当前音色库：{}", ui.sf2_label)
    } else {
        format!("SoundFont: {}", ui.sf2_label)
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
        div { class: "center options-row compact",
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
                        let old = c.arrange_density;
                        c.arrange_density = next;
                        if ready {
                            let res = c.regenerate_arrangement(now_millis());
                            match res {
                                Ok(arr) => status_msg.set(if is_zh {
                                    format!("已切换为「{}」层次（{}）", density_label(next, locale), format_chord_preview(&arr.chords))
                                } else {
                                    format!("Updated density to {}", density_label(next, locale))
                                }),
                                Err(e) => {
                                    c.arrange_density = old;
                                    status_msg.set(format!("{e}"));
                                }
                            }
                        }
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
                        match ctrl.write().set_harmony_flavor(next, now_millis()) {
                            Ok(Some(arr)) => status_msg.set(if is_zh {
                                format!("已切换为「{}」和声（{}）", harmony_label(next, locale), format_chord_preview(&arr.chords))
                            } else {
                                format!("Harmony updated to {} ({})", harmony_label(next, locale), format_chord_preview(&arr.chords))
                            }),
                            Ok(None) => {}
                            Err(e) => status_msg.set(format!("{e}")),
                        }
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
                    if is_zh { "自由选择伴奏配器（可任意增减组合）" } else { "Custom backing instruments (mix freely)" }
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
            div { class: "heading",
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
                        if is_zh { "可先选一种风格预设，再自由增减任意伴奏乐器、挑选各自音色与和声色彩。" }
                        else { "Pick a style preset, then freely add/remove instruments, timbres, and harmony." }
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
                        {band_picker}
                        // Pre-generation per-instrument timbre picker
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
                        {params_row}
                    }
                }
            } else {
                // Main Audition + Multi-track Timeline + Interactive Chord Strip Panel
                div { class: "panel",
                    div { class: "row-between",
                        div { class: "controls",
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
                                    let (was_playing, prev_src) = {
                                        let c = ctrl.read();
                                        (c.is_playing_audio(), c.audition_source)
                                    };
                                    let res = ctrl.write().regenerate_arrangement(now_millis());
                                    match res {
                                        Ok(arr) => {
                                            let var_no = ctrl.read().variation_counter;
                                            let preview = format_chord_preview(&arr.chords);
                                            status_msg.set(if is_zh {
                                                format!("已生成新编曲方案 #{var_no}（{preview}）")
                                            } else {
                                                format!("Generated variation #{var_no} ({preview})")
                                            });
                                            if was_playing {
                                                if let Err(play_err) =
                                                    ctrl.write().play_audible_preview(prev_src)
                                                {
                                                    status_msg.set(format!("{play_err}"));
                                                }
                                            }
                                        }
                                        Err(e) => {
                                            status_msg.set(if is_zh && e.message.contains("All bars are pinned") {
                                                "所有小节均已固定，请先取消固定至少一个小节再换编曲。".into()
                                            } else {
                                                format!("{e}")
                                            });
                                        }
                                    }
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

                    div { class: "timeline", dangerous_inner_html: "{active_svg}" }

                    // Interactive Chord Progression Bar (always visible & editable)
                    div { class: "chord-strip",
                        div { class: "row-between",
                            span { class: "muted",
                                if is_zh { "和弦进行（点小节可直接换和弦或固定）：{chords_summary}" }
                                else { "Chords (click any bar to edit or pin): {chords_summary}" }
                            }
                        }
                        div { class: "chord-grid",
                            for slot in ui.chords.iter() {
                                {
                                    let b = slot.bar_index;
                                    let is_pinned = ui.pinned_bars.contains(&b) || slot.fixed;
                                    let is_sel = selected_bar == b;
                                    let cname = slot.chord.display_name(false);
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
                            div { class: "controls", style: "margin: 4px 0;",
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
                                    onclick: move |_| ctrl.write().toggle_pin_bar(selected_bar),
                                    if selected_bar_pinned {
                                        if is_zh { "取消固定" } else { "Unpin" }
                                    } else if is_zh {
                                        "固定此小节" } else { "Pin Bar" }
                                }
                                button {
                                    disabled: selected_bar_pinned,
                                    onclick: move |_| match ctrl.write().rearrange_single_bar(selected_bar, now_millis()) {
                                        Ok(_) => status_msg.set(if is_zh {
                                            format!("已仅重配第 {selected_bar} 小节（其余小节冻结不变）")
                                        } else {
                                            format!("Re-arranged Bar {selected_bar} only")
                                        }),
                                        Err(e) => status_msg.set(format!("{e}")),
                                    },
                                    if is_zh { "仅重配此小节" } else { "Re-arrange Bar" }
                                }
                            }
                            if !selected_bar_pinned && !ui.chord_palette.is_empty() {
                                div { class: "chord-palette",
                                    span { class: "muted", if is_zh { "直接选和弦：" } else { "Pick chord:" } }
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
                }

                if !ui.has_active_backing {
                    p { class: "warn-bar",
                        if is_zh { "全部伴奏轨已静音，请取消至少一条伴奏轨的静音再导出音频。" }
                        else { "All backing tracks are muted; unmute at least one track below to export audio." }
                    }
                }

                // Visible Orchestration & Mixer Studio (NO longer hidden in closed details!)
                div { class: "panel studio-panel",
                    div { class: "row-between",
                        strong { if is_zh { "配器与分轨混音台" } else { "Orchestration & Mixer Studio" } }
                        div { class: "style-pills",
                            for st in Style::ALL {
                                {
                                    let active = st == style;
                                    rsx! {
                                        button {
                                            class: if active { "chip active" } else { "chip" },
                                            onclick: move |_| {
                                                match ctrl.write().select_style_preset(st, now_millis()) {
                                                    Ok(Some(_)) => status_msg.set(if is_zh {
                                                        format!("已切换为「{}」风格预设", style_label(st, locale))
                                                    } else {
                                                        format!("Switched to {} preset", style_label(st, locale))
                                                    }),
                                                    Ok(None) => {}
                                                    Err(e) => status_msg.set(format!("{e}")),
                                                }
                                            },
                                            "{style_label(st, locale)}"
                                        }
                                    }
                                }
                            }
                        }
                    }

                    {params_row}
                    {band_picker}

                    // Per-track Timbre + Solo + Mute + Gain + Remove Mixer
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
                                            strong { "{tname}" }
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
                                            span { class: "muted", "{gain:+.1} dB" }
                                        }
                                        div { class: "controls", style: "margin: 0;",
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

            div { class: "row-between actions",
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
                            match ctrl.write().generate_song(style, now_millis()) {
                                Ok(arr) => status_msg.set(if is_zh {
                                    format!("已生成编曲（{}）", format_chord_preview(&arr.chords))
                                } else {
                                    format!("Arrangement created ({})", format_chord_preview(&arr.chords))
                                }),
                                Err(e) => status_msg.set(format!("{e}")),
                            }
                        },
                        if is_zh { "生成编曲" } else { "Create arrangement" } {icon("next")}
                    }
                }
            }

            if ready {
                details { class: "options",
                    summary { if is_zh { "原声对齐、音色库与版本收藏" } else { "Vocal alignment, SoundFont & versions" } }
                    if ui.has_vocal_clip {
                        div { class: "controls",
                            button {
                                onclick: move |_| {
                                    ctrl.write().stop_audio();
                                    show_tap_beat.set(true);
                                },
                                if is_zh { "对齐原声节拍" } else { "Align recording" }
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
                            if !can_vocal_mix {
                                span { class: "muted",
                                    if is_zh { "对齐后开启跟随原唱，即可试听和导出人声混音。" }
                                    else { "Align and enable Follow Vocal to export your vocal mix." }
                                }
                            }
                        }
                    }

                    // SF2 SoundFont bank loader
                    div { class: "sf2-bar",
                        span { class: "muted", "{sf2_text}" }
                        div { class: "controls", style: "margin: 0;",
                            button {
                                onclick: move |_| {
                                    if let Some(path) = rfd::FileDialog::new()
                                        .add_filter("SoundFont", &["sf2"])
                                        .pick_file()
                                    {
                                        match ctrl.write().load_sf2_bank(&path) {
                                            Ok(name) => status_msg.set(if is_zh {
                                                format!("已加载音色库：{name}（试听与 WAV 导出均生效）")
                                            } else {
                                                format!("Loaded SoundFont: {name}")
                                            }),
                                            Err(e) => status_msg.set(format!("{e}")),
                                        }
                                    }
                                },
                                if is_zh { "加载 .sf2 音色库…" } else { "Load .sf2 SoundFont…" }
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
                                    if is_zh { "恢复内置音色" } else { "Use Built-in Synth" }
                                }
                            }
                        }
                    }

                    // Version & Favorites
                    div { class: "controls",
                        span { class: "muted", if is_zh { "已锁主旋律：" } else { "Locked Melody:" } }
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
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
