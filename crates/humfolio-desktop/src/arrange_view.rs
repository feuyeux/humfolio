#![forbid(unsafe_code)]

//! Step 3 (`Arrange`) view: style/density/re-roll generation, lead-melody instrument audition,
//! vocal+backing follow-along check, local `.sf2` SoundFont bank loading, chord swapping,
//! backing mixer, and multi-track timeline / staff score view.

use std::time::{SystemTime, UNIX_EPOCH};

use dioxus::prelude::*;
use humfolio_audio::AuditionSource;
use humfolio_core::{ArrangeDensity, LeadTimbre, Locale, PlaybackMode, Style, TrackRole};
use humfolio_desktop::{AppController, StepPage};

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
            "内置音色".to_string()
        } else {
            "Built-in Enhanced Synth (no .sf2 loaded)".to_string()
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

    let ready = ui.active_arrangement_id.is_some();
    let style = ui.active_style;
    let picker = rsx! {
        div { class: "instruments",
            div { class: "choices",
                for st in Style::ALL {
                    {
                        let (symbol,zh,en) = match st {
                            Style::PianoBallad => ("keys","钢琴伴奏","Solo piano"),
                            Style::LightPop => ("pop","电钢 · 贝斯 · 鼓","Keys · Bass · Drums"),
                            Style::AcousticGuitar => ("guitar","吉他 · 贝斯 · 弦乐","Guitar · Bass · Strings"),
                            Style::WarmStrings => ("strings","弦乐 · 钢琴 · 贝斯","Strings · Piano · Bass"),
                        };
                        rsx! {
                            button { class: "choice", aria_pressed: st==style,
                                onclick: move |_| {
                                    if ready {
                                        if st!=style {report(status_msg,ctrl.write().generate_song(st,now_millis()),locale);}
                                    } else {ctrl.write().active_style=st;}
                                },
                                {icon(symbol)}
                                strong { "{style_label(st, locale)}" }
                                span { if is_zh {"{zh}"} else {"{en}"} }
                                if st==style { i { {icon("check")} } }
                            }
                        }
                    }
                }
            }
            div { class: "center options-row",
                label { if is_zh {"主旋律乐器"} else {"Lead"}
                    select {
                        aria_label: "Lead Melody Instrument",
                        value: lead_code(ui.lead_timbre),
                        onchange: move |ev| {
                            let next = match ev.value().as_str() {
                                "electric_piano" => LeadTimbre::ElectricPiano,
                                "strings" => LeadTimbre::Strings,
                                "flute" => LeadTimbre::Flute,
                                _ => LeadTimbre::Piano,
                            };
                            report(status_msg,ctrl.write().set_lead_timbre(next),locale);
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
                label { if is_zh {"伴奏层次"} else {"Density"}
                    select { value: density_code(ui.arrange_density),
                        onchange: move |ev| {
                            let next = match ev.value().as_str() {
                                "sparse" => ArrangeDensity::Sparse,
                                "full" => ArrangeDensity::Full,
                                _ => ArrangeDensity::Balanced,
                            };
                            let mut c=ctrl.write();
                            let old=c.arrange_density;
                            c.arrange_density=next;
                            if ready {
                                let result=c.generate_song(style,now_millis());
                                if result.is_err() { c.arrange_density=old; }
                                report(status_msg,result,locale);
                            }
                        },
                        for d in ArrangeDensity::ALL {
                            option { value: density_code(d), selected: d==ui.arrange_density, "{density_label(d,locale)}" }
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
                    h1 { if is_zh {"听听编曲"} else {"Review your arrangement"} }
                    p { class: "subtitle", "{style_label(style,locale)} · {lead_label(ui.lead_timbre,locale)}" if is_zh {"主旋律"} else {" lead"} }
                } else {
                    h1 { if is_zh {"选择配器"} else {"Choose instruments"} }
                    p { class: "subtitle", if is_zh {"选一种伴奏，再挑一件乐器来演奏主旋律。"} else {"Pick a backing style and an instrument for your melody."} }
                }
            }
            if !ready {
                {picker.clone()}
            } else {
                div { class: "panel",
                    div { class: "row-between",
                        div { class: "controls",
                            {playback(ctrl,status_msg,ui,AuditionSource::PianoGuide,if is_zh {"试听整曲"} else {"Play song"})}
                            if ui.has_active_backing {
                                {playback(ctrl,status_msg,ui,AuditionSource::BackingOnly,if is_zh {"只听伴奏"} else {"Backing"})}
                            }
                        }
                        button { class: "plain", onclick: move |_| report(status_msg,ctrl.write().generate_song(style,now_millis()),locale),
                            {icon("redo")} if is_zh {"换个编曲"} else {"New variation"}
                        }
                    }
                    div { class: "timeline", dangerous_inner_html: "{active_svg}" }
                }
                if !ui.has_active_backing { p { class: "warn-bar", if is_zh {"伴奏已静音，请展开「调整配器和音量」恢复伴奏。"} else {"Unmute a track below to export audio."} } }
            }
            div { class: "row-between actions",
                button { class: "plain", onclick: move |_| go(ctrl,status_msg,StepPage::Edit),
                    {icon("back")} if is_zh {"修改主旋律"} else {"Edit melody"}
                }
                if ready {
                    button { class: "primary large", onclick: move |_| go(ctrl,status_msg,StepPage::Export),
                        if is_zh {"前往导出"} else {"Continue to export"} {icon("next")}
                    }
                } else {
                    button { class: "primary large", onclick: move |_| report(status_msg,ctrl.write().generate_song(style,now_millis()),locale),
                        if is_zh {"生成编曲"} else {"Create arrangement"} {icon("next")}
                    }
                }
            }
            if ready {
                details { class: "options",
                    summary { if is_zh {"调整配器和音量"} else {"Instruments and volume"} }
                    {picker}
                    // Per-track Backing Mixer (I-05: MelodyGuide never appears here)
                    div { class: "mixer-panel",
                        strong { if is_zh { "伴奏音量" } else { "Backing mixer" } }
                        if !ui.has_active_backing {
                            div { class: "warn-bar",
                                if is_zh {
                                    "请取消至少一条伴奏轨的静音，再导出音频。"
                                } else {
                                    "All backing tracks are muted (AUDIO_ALL_MUTED): pure-backing WAV export is disabled; MIDI export remains available."
                                }
                            }
                        }
                        for track in ui.active_tracks.iter().filter(|t| t.role.is_backing()) {
                            {
                                let role = track.role;
                                let muted = track.muted;
                                let gain = track.gain_db;
                                let tname = if is_zh { track_label_zh(role) } else { track.name.as_str() };
                                rsx! {
                                    div { class: "mixer-row",
                                        span { strong { "{tname}" } span { class: "muted", " · {gain:+.1} dB" } }
                                        div { class: "controls", style: "margin: 0;",
                                            button {
                                                class: if muted { "danger" } else { "" },
                                                onclick: move |_| {
                                                    if let Err(e) = ctrl.write().toggle_backing_track_mute(role) {
                                                        status_msg.set(format!("{e}"));
                                                    }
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
                                                    if let Err(e) = ctrl.write().adjust_backing_track_gain(role, -2.0) {
                                                        status_msg.set(format!("{e}"));
                                                    }
                                                },
                                                "-2 dB"
                                            }
                                            button {
                                                onclick: move |_| {
                                                    if let Err(e) = ctrl.write().adjust_backing_track_gain(role, 2.0) {
                                                        status_msg.set(format!("{e}"));
                                                    }
                                                },
                                                "+2 dB"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                details { class: "options",
                    summary { if is_zh {"和弦、原声与版本"} else {"Chords, vocals and versions"} }
                    div { class: "controls",
                        button { onclick: move |_| show_staff_in_arrange.set(!use_staff),
                            if use_staff { if is_zh {"多轨视图"} else {"Tracks"} } else if is_zh {"五线谱"} else {"Staff"}
                        }
                    }
                    if ui.has_vocal_clip {
                        div { class: "controls",
                            button {
                                onclick: move |_| {
                                    ctrl.write().stop_audio();
                                    show_tap_beat.set(true);
                                },
                                if is_zh {"对齐原声节拍"} else {"Align recording"}
                            }
                            if has_reliable_beat_map {
                                button {
                                    onclick: move |_| {
                                        let mut c=ctrl.write();
                                        c.stop_audio();
                                        c.playback_mode = if playback_mode == PlaybackMode::SteadyTempo {
                                            PlaybackMode::FollowVocal
                                        } else { PlaybackMode::SteadyTempo };
                                    },
                                    if playback_mode == PlaybackMode::FollowVocal { "{cat.mode_follow_vocal} ⇄" } else { "{cat.mode_steady_tempo} ⇄" }
                                }
                            }
                            if can_vocal_mix {
                                {playback(ctrl,status_msg,ui,AuditionSource::VocalWithBacking,if is_zh {"原声与伴奏"} else {"Vocal mix"})}
                            } else {
                                span { class:"muted", if is_zh {"对齐后开启跟随原唱，即可试听和导出人声混音。"} else {"Align and enable Follow Vocal to export your vocal mix."} }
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

                    // Chord grid & single-bar editing
                    div { class: "chord-grid",
                        for slot in ui.chords.iter() {
                            {
                                let b = slot.bar_index;
                                let is_pinned = ui.pinned_bars.contains(&b) || slot.fixed;
                                let is_sel = selected_bar == b;
                                let cname = slot.chord.display_name(false);
                                let alt_suffix = slot
                                    .alternative
                                    .map(|a| format!(" (alt {})", a.display_name(false)))
                                    .unwrap_or_default();
                                rsx! {
                                    button {
                                        class: if is_sel { "chord-cell active" } else { "chord-cell" },
                                        onclick: move |_| ctrl.write().selected_bar = b,
                                        if is_zh { "第{b}小节: {cname}{alt_suffix} " } else { "Bar {b}: {cname}{alt_suffix} " }
                                        if is_pinned { "[PIN]" }
                                    }
                                }
                            }
                        }
                    }

                    div { class: "controls",
                        button {
                            onclick: move |_| ctrl.write().toggle_pin_bar(selected_bar),
                            if is_zh { "固定 / 取消固定第 {selected_bar} 小节" } else { "Pin / Unpin Bar {selected_bar}" }
                        }
                        button {
                            disabled: selected_bar_pinned || selected_alt_label.is_none(),
                            onclick: move |_| match ctrl.write().swap_bar_chord(selected_bar) {
                                Ok(_) => status_msg.set(if is_zh {
                                    format!("已切换第 {selected_bar} 小节和弦（其他小节冻结不变）")
                                } else {
                                    format!("Swapped Bar {selected_bar} to alternative chord (exterior frozen)")
                                }),
                                Err(e) => status_msg.set(format!("{e}")),
                            },
                            if let Some(ref alt) = selected_alt_label {
                                if is_zh { "换备选和弦：{alt}" } else { "Try Alt Chord: {alt}" }
                            } else if is_zh {
                                "无备选和弦"
                            } else {
                                "No Alt Chord"
                            }
                        }
                        button {
                            onclick: move |_| {
                                let seed = now_millis();
                                match ctrl.write().rearrange_single_bar(selected_bar, seed) {
                                    Ok(_) => status_msg.set(if is_zh {
                                        format!("已仅重配第 {selected_bar} 小节（其余小节冻结不变）")
                                    } else {
                                        format!("Re-arranged Bar {selected_bar} only (exterior frozen)")
                                    }),
                                    Err(e) => status_msg.set(format!("{e}")),
                                }
                            },
                            if is_zh { "仅重配第 {selected_bar} 小节" } else { "Re-arrange Bar {selected_bar} Only" }
                        }
                    }

                    // Version & Favorites header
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

pub fn style_label(style: Style, locale: Locale) -> &'static str {
    let is_zh = locale == Locale::Zh;
    match (style, is_zh) {
        (Style::PianoBallad, true) => "钢琴抒情",
        (Style::PianoBallad, false) => "Piano Ballad",
        (Style::LightPop, true) => "轻流行",
        (Style::LightPop, false) => "Light Pop",
        (Style::AcousticGuitar, true) => "民谣吉他",
        (Style::AcousticGuitar, false) => "Acoustic Guitar",
        (Style::WarmStrings, true) => "弦乐抒情",
        (Style::WarmStrings, false) => "Warm Strings",
    }
}

fn density_code(d: ArrangeDensity) -> &'static str {
    match d {
        ArrangeDensity::Sparse => "sparse",
        ArrangeDensity::Balanced => "balanced",
        ArrangeDensity::Full => "full",
    }
}

fn density_label(d: ArrangeDensity, locale: Locale) -> &'static str {
    let is_zh = locale == Locale::Zh;
    match (d, is_zh) {
        (ArrangeDensity::Sparse, true) => "稀疏",
        (ArrangeDensity::Sparse, false) => "Sparse",
        (ArrangeDensity::Balanced, true) => "标准",
        (ArrangeDensity::Balanced, false) => "Balanced",
        (ArrangeDensity::Full, true) => "饱满",
        (ArrangeDensity::Full, false) => "Full",
    }
}

fn lead_code(lt: LeadTimbre) -> &'static str {
    match lt {
        LeadTimbre::Piano => "piano",
        LeadTimbre::ElectricPiano => "electric_piano",
        LeadTimbre::Strings => "strings",
        LeadTimbre::Flute => "flute",
    }
}

pub fn lead_label(lt: LeadTimbre, locale: Locale) -> &'static str {
    let is_zh = locale == Locale::Zh;
    match (lt, is_zh) {
        (LeadTimbre::Piano, true) => "钢琴",
        (LeadTimbre::Piano, false) => "Piano",
        (LeadTimbre::ElectricPiano, true) => "电钢",
        (LeadTimbre::ElectricPiano, false) => "Electric Piano",
        (LeadTimbre::Strings, true) => "弦乐",
        (LeadTimbre::Strings, false) => "Strings",
        (LeadTimbre::Flute, true) => "长笛",
        (LeadTimbre::Flute, false) => "Flute",
    }
}

fn track_label_zh(role: TrackRole) -> &'static str {
    match role {
        TrackRole::MelodyGuide => "主旋律示范",
        TrackRole::Piano => "钢琴",
        TrackRole::Keyboard => "电钢键盘",
        TrackRole::Guitar => "民谣吉他",
        TrackRole::Strings => "弦乐铺底",
        TrackRole::Bass => "贝斯",
        TrackRole::Drums => "鼓组",
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
