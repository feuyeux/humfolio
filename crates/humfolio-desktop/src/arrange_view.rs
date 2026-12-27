#![forbid(unsafe_code)]

//! Step 3 (`Arrange`) view: style/density/re-roll generation, lead-melody instrument audition,
//! vocal+backing follow-along check, local `.sf2` SoundFont bank loading, chord swapping,
//! backing mixer, and multi-track timeline / staff score view.

use std::time::{SystemTime, UNIX_EPOCH};

use dioxus::prelude::*;
use humfolio_audio::AuditionSource;
use humfolio_core::{ArrangeDensity, LeadTimbre, Locale, PlaybackMode, Style, TrackRole};
use humfolio_desktop::{AppController, StepPage};

use crate::views::UiSnapshot;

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
            "内置升级合成音色（未加载外部 .sf2）".to_string()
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

    rsx! {
        section { class: "card",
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
                button {
                    onclick: move |_| match ctrl.write().fork_draft_from_active() {
                        Ok(_) => status_msg.set(if is_zh {
                            "已基于主旋律派生新草稿（返回校谱修改，原版保留）".into()
                        } else {
                            "Forked new editable draft (locked melody preserved)".into()
                        }),
                        Err(e) => status_msg.set(format!("{e}")),
                    },
                    if is_zh { "返回修改主旋律（派生草稿）" } else { "Fork New Draft" }
                }
            }

            div { class: "info-note",
                if is_zh {
                    "提示：人声已在「1. 录入 → 生成乐谱」转为音符草稿，并在「2. 校谱 → 锁定旋律并编曲」固化为上方主旋律。下面可自由换风格、密度和主旋律乐器试听；导出的「纯伴奏 WAV」会自动隔离原声与主旋律示范轨。"
                } else {
                    "Note: Your vocal was converted to notes in Step 1 and locked as the lead melody in Step 2. Choose styles, density, and lead instrument below to audition; Pure Backing WAV export strictly excludes raw vocals and the guide track."
                }
            }

            // Style, density & regenerate controls
            div { class: "section-box",
                div { class: "section-title",
                    if is_zh { "1. 编曲风格与织体生成" } else { "1. Arrangement Style & Density" }
                }
                div { class: "controls",
                    for st in Style::ALL {
                        {
                            let label = style_label(st, locale);
                            let is_cur = ui.active_style == st;
                            let default_seed = match st {
                                Style::PianoBallad => 11,
                                Style::LightPop => 41,
                                Style::AcousticGuitar => 29,
                                Style::WarmStrings => 73,
                            };
                            rsx! {
                                button {
                                    class: if is_cur { "primary" } else { "" },
                                    onclick: move |_| match ctrl.write().switch_arrange_style(st, default_seed) {
                                        Ok(_) => status_msg.set(if is_zh {
                                            format!("已生成「{label}」编曲")
                                        } else {
                                            format!("Generated '{label}' arrangement")
                                        }),
                                        Err(e) => status_msg.set(format!("{e}")),
                                    },
                                    "{label}"
                                }
                            }
                        }
                    }
                    select {
                        aria_label: "Arrangement Density",
                        value: density_code(ui.arrange_density),
                        onchange: move |ev| {
                            let next = match ev.value().as_str() {
                                "sparse" => ArrangeDensity::Sparse,
                                "full" => ArrangeDensity::Full,
                                _ => ArrangeDensity::Balanced,
                            };
                            let seed = now_millis();
                            let res = {
                                let mut c = ctrl.write();
                                c.arrange_density = next;
                                c.regenerate_arrangement(seed)
                            };
                            match res {
                                Ok(_) => status_msg.set(if is_zh {
                                    format!("已按「{}」织体重新编曲", density_label(next, Locale::Zh))
                                } else {
                                    format!("Re-arranged with {} density", density_label(next, Locale::En))
                                }),
                                Err(e) => status_msg.set(format!("{e}")),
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
                    button {
                        class: "primary",
                        onclick: move |_| {
                            let seed = now_millis();
                            match ctrl.write().regenerate_arrangement(seed) {
                                Ok(arr) => status_msg.set(if is_zh {
                                    format!("已重新生成编曲方案（{} 小节，{} 轨，seed={}）", arr.chords.len(), arr.tracks.len(), arr.seed)
                                } else {
                                    format!("Generated new variation ({} bars, {} tracks, seed={})", arr.chords.len(), arr.tracks.len(), arr.seed)
                                }),
                                Err(e) => status_msg.set(format!("{e}")),
                            }
                        },
                        if is_zh { "↻ 重新编曲（换方案）" } else { "↻ Regenerate Variation" }
                    }
                }
            }

            // Lead melody instrument & playback audition controls
            div { class: "section-box",
                div { class: "section-title",
                    if is_zh { "2. 主旋律乐器与试听对比" } else { "2. Lead Melody Instrument & Audition" }
                }
                div { class: "controls",
                    span { class: "muted", if is_zh { "主旋律音色：" } else { "Lead Timbre:" } }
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
                            let restart = {
                                let mut c = ctrl.write();
                                c.lead_timbre = next;
                                c.is_playing_audio() && c.audition_source == AuditionSource::PianoGuide
                            };
                            if restart {
                                let _ = ctrl.write().play_audible_preview(AuditionSource::PianoGuide);
                            }
                            status_msg.set(if is_zh {
                                format!("主旋律试听音色已切换为「{}」", lead_label(next, Locale::Zh))
                            } else {
                                format!("Lead timbre switched to {}", lead_label(next, Locale::En))
                            });
                        },
                        for lt in LeadTimbre::ALL {
                            option {
                                value: lead_code(lt),
                                selected: lt == ui.lead_timbre,
                                "{lead_label(lt, locale)}"
                            }
                        }
                    }
                    button {
                        onclick: move |_| match ctrl.write().play_audible_preview(AuditionSource::BackingOnly) {
                            Ok(()) => status_msg.set(if is_zh { "正在播放纯伴奏…".into() } else { "Playing backing only…".into() }),
                            Err(e) => status_msg.set(format!("{e}")),
                        },
                        if is_zh { "▶ 纯伴奏" } else { "▶ Backing Only" }
                    }
                    button {
                        class: "primary",
                        onclick: move |_| match ctrl.write().play_audible_preview(AuditionSource::PianoGuide) {
                            Ok(()) => status_msg.set(if is_zh {
                                "正在播放主旋律（乐器）+ 伴奏…".into()
                            } else {
                                "Playing lead melody + backing…".into()
                            }),
                            Err(e) => status_msg.set(format!("{e}")),
                        },
                        if is_zh { "▶ 主旋律 + 伴奏" } else { "▶ Lead + Backing" }
                    }
                    button {
                        onclick: move |_| match ctrl.write().play_melody_only() {
                            Ok(()) => status_msg.set(if is_zh {
                                "正在单独试听乐器主旋律…".into()
                            } else {
                                "Playing lead melody only…".into()
                            }),
                            Err(e) => status_msg.set(format!("{e}")),
                        },
                        if is_zh { "▶ 仅主旋律（乐器）" } else { "▶ Lead Only" }
                    }
                    button {
                        disabled: !can_vocal_mix,
                        onclick: move |_| match ctrl.write().play_audible_preview(AuditionSource::VocalWithBacking) {
                            Ok(()) => status_msg.set(if is_zh {
                                "正在播放原声 + 伴奏（跟唱混音）…".into()
                            } else {
                                "Playing vocal + backing mix…".into()
                            }),
                            Err(e) => status_msg.set(format!("{e}")),
                        },
                        if is_zh { "▶ 原声 + 伴奏" } else { "▶ Vocal + Backing" }
                    }
                    button {
                        onclick: move |_| ctrl.write().stop_audio(),
                        if is_zh { "⏹ 停止" } else { "⏹ Stop" }
                    }
                    button {
                        title: if is_zh { "切换「按谱匀速 / 跟随原唱」播放模式" } else { "Toggle SteadyTempo / FollowVocal mode" },
                        onclick: move |_| {
                            let needs_tap = !has_reliable_beat_map && playback_mode == PlaybackMode::SteadyTempo;
                            if needs_tap {
                                status_msg.set(if is_zh {
                                    "尚未对齐原声节拍，已打开对齐弹窗（可一键按人声音符对齐或手动点拍）".into()
                                } else {
                                    "BeatMap not aligned yet — opened alignment dialog".into()
                                });
                                show_tap_beat.set(true);
                            } else {
                                let next_mode = if playback_mode == PlaybackMode::SteadyTempo {
                                    PlaybackMode::FollowVocal
                                } else {
                                    PlaybackMode::SteadyTempo
                                };
                                ctrl.write().playback_mode = next_mode;
                                status_msg.set(if is_zh {
                                    if next_mode == PlaybackMode::FollowVocal {
                                        "已切换为「跟随原唱」模式".into()
                                    } else {
                                        "已切换为「按谱匀速」模式".into()
                                    }
                                } else if next_mode == PlaybackMode::FollowVocal {
                                    "Switched to Follow Vocal mode".into()
                                } else {
                                    "Switched to Steady Tempo mode".into()
                                });
                            }
                        },
                        if playback_mode == PlaybackMode::FollowVocal { "{cat.mode_follow_vocal} ⇄" } else { "{cat.mode_steady_tempo} ⇄" }
                    }
                    button {
                        onclick: move |_| {
                            status_msg.set(if is_zh {
                                "已打开原声节拍对齐弹窗".into()
                            } else {
                                "Opened vocal beat alignment dialog".into()
                            });
                            show_tap_beat.set(true);
                        },
                        if is_zh { "点拍对齐原声…" } else { "Tap Beat Align…" }
                    }
                }
                if !can_vocal_mix {
                    div { class: "muted",
                        if is_zh {
                            "要开启「原声 + 伴奏」跟唱试听与混音导出，请先点击「点拍对齐原声…」生成可靠节拍映射并切到「跟随原唱」模式。"
                        } else {
                            "To enable Vocal + Backing audition and mix export, click 'Tap Beat Align…' to create a reliable beat map and switch to Follow Vocal mode."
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
                                    "已恢复内置升级合成音色".into()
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
                button {
                    class: "primary",
                    onclick: move |_| ctrl.write().step = StepPage::Export,
                    if is_zh { "前往{cat.step_export}" } else { "Proceed to {cat.step_export}" }
                }
            }

            // Per-track Backing Mixer (I-05: MelodyGuide never appears here)
            div { class: "mixer-panel",
                strong { if is_zh { "伴奏分轨混音（仅伴奏轨，主旋律示范轨已隔离）" } else { "Backing Track Mixer (Guide Isolated)" } }
                if !ui.has_active_backing {
                    div { class: "warn-bar",
                        if is_zh {
                            "所有伴奏轨已静音（AUDIO_ALL_MUTED）：纯伴奏 WAV 导出已禁用；MIDI 仍可导出。"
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

            // Multi-track timeline vs Staff view
            div { class: "row-between",
                strong {
                    if use_staff {
                        if is_zh { "五线谱视图（含和弦）" } else { "Staff Score (with Chords)" }
                    } else if is_zh {
                        "多轨编曲总览（主旋律 + 和弦 + 伴奏轨）"
                    } else {
                        "Multi-Track Arrangement Timeline"
                    }
                }
                button {
                    onclick: move |_| show_staff_in_arrange.set(!use_staff),
                    if use_staff {
                        if is_zh { "切回多轨总览" } else { "Show Multi-Track Timeline" }
                    } else if is_zh {
                        "查看五线谱"
                    } else {
                        "Show Staff View"
                    }
                }
            }
            div { class: "score-canvas", dangerous_inner_html: "{active_svg}" }
        }
    }
}

fn style_label(style: Style, locale: Locale) -> &'static str {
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
        (ArrangeDensity::Sparse, true) => "织体：稀疏",
        (ArrangeDensity::Sparse, false) => "Density: Sparse",
        (ArrangeDensity::Balanced, true) => "织体：标准",
        (ArrangeDensity::Balanced, false) => "Density: Balanced",
        (ArrangeDensity::Full, true) => "织体：饱满",
        (ArrangeDensity::Full, false) => "Density: Full",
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

fn lead_label(lt: LeadTimbre, locale: Locale) -> &'static str {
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
