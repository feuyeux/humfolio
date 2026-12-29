#![forbid(unsafe_code)]

//! Modular Dioxus Desktop step views (`Record`, `Edit`, `Arrange`, `Export`) and modals.

use std::collections::BTreeSet;

use dioxus::prelude::*;
use humfolio_audio::{AudioDeviceInfo, AuditionSource};
use humfolio_core::{
    ArrangeDensity, ArrangementTrack, ChordSlot, EditOp, ExportFormat, KeySignature, LeadTimbre,
    Locale, MessageCatalog, Meter, PlaybackMode, Project, ScoreNote, ScoreView, Style,
};
use humfolio_desktop::{AppController, RecordingFeedback, StepPage};
use humfolio_infer::TranscriptionSensitivity;
use uuid::Uuid;

use crate::modals::export_with_dialog;

/// View model projected from `AppController` for a single render frame.
pub struct UiSnapshot {
    pub score_range: (u64, u64),
    pub audition_source: AuditionSource,
    pub cat: MessageCatalog,
    pub prefs_view: ScoreView,
    pub show_names: bool,
    pub svg_markup: String,
    pub selected_id: Option<String>,
    pub is_recording: bool,
    pub is_playing: bool,
    pub playhead_sec: f64,
    pub rec_sec: f64,
    pub rec_wall_sec: f64,
    pub rec_rms: f32,
    pub rec_peak_rms: f32,
    pub rec_device_name: String,
    pub rec_stream_lost: bool,
    pub rec_stream_error: Option<String>,
    pub rec_feedback: RecordingFeedback,
    pub rec_live_peaks: Vec<(f32, f32)>,
    pub waveform_source_label: String,
    pub preroll_enabled: bool,
    pub selected_input_device: Option<String>,
    pub input_devices: Vec<AudioDeviceInfo>,
    pub bpm: u16,
    pub meter: Meter,
    pub trim_s: f64,
    pub trim_e: f64,
    pub waveform_peaks: Vec<(f32, f32)>,
    pub draft_notes: Vec<ScoreNote>,
    pub doubt_ids: Vec<String>,
    pub multi_sel: BTreeSet<String>,
    pub chords: Vec<ChordSlot>,
    pub active_tracks: Vec<ArrangementTrack>,
    pub has_active_backing: bool,
    pub active_favorited: bool,
    pub favorite_arrangements: Vec<(String, Style, u64)>,
    pub melody_versions: Vec<(String, u32)>,
    pub active_melody_id: Option<String>,
    pub active_arrangement_id: Option<String>,
    pub pinned_bars: Vec<u32>,
    pub selected_bar: u32,
    pub active_style: Style,
    pub arrange_density: ArrangeDensity,
    pub lead_timbre: LeadTimbre,
    pub transcription_sensitivity: TranscriptionSensitivity,
    pub sf2_label: String,
    pub arrange_timeline_svg: String,
    pub arrange_staff_svg: String,
    pub has_vocal_clip: bool,
    pub playback_mode: PlaybackMode,
    pub has_reliable_beat_map: bool,
    pub active_job: Option<humfolio_desktop::JobStatusView>,
    pub has_audio: bool,
    pub total_dur_sec: f64,
    pub saved_projects: Vec<Project>,
    pub diag_json: String,
}

pub fn icon(name: &str) -> Element {
    let path = match name {
        "folder" => "M3 6a2 2 0 0 1 2-2h5l2 3h7a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM3 10h18",
        "settings" => "M3 7h4m4 0h10M3 17h10m4 0h4M7 4v6h4V4zM13 14v6h4v-6z",
        "check" => "m5 12 4 4 10-10",
        "mic" => "M8 6a4 4 0 0 1 8 0v6a4 4 0 1 1-8 0zM5 11v1a7 7 0 1 0 14 0v-1M12 19v3M9 22h6",
        "music" => "M9 17V5l11-2v12M9 17a3.5 3 0 1 1-7 0 3.5 3 0 1 1 7 0M20 15a3.5 3 0 1 1-7 0 3.5 3 0 1 1 7 0",
        "upload" => "M12 15V3m-5 5 5-5 5 5M4 15v5h16v-5",
        "download" => "M12 3v12m-5-5 5 5 5-5M4 16v5h16v-5",
        "lock" => "M5 10h14v11H5zM8 10V7a4 4 0 0 1 8 0v3M12 14v3",
        "next" => "M4 12h16m-6-6 6 6-6 6",
        "back" => "M20 12H4m6-6-6 6 6 6",
        "redo" => "M3 5v6h6M3 11a9 9 0 1 1 2 7",
        "stop" => "M6 6h12v12H6z",
        "play" => "M7 4v16l12-8z",
        "keys" => "M2 5h20v14H2zM7 5v14M12 5v14M17 5v14M6 5v8h2V5M16 5v8h2V5",
        "guitar" => "m13 11 7-8 2 2-8 7c2 5-1 9-6 9-6 0-7-7-4-10 2-1 2-5 6-4l3 4M11 14a2 2 0 1 1-4 0 2 2 0 0 1 4 0",
        "pop" => "M4 10v4M8 5v14M12 8v8M16 3v18M20 9v6",
        _ => "M3 18Q10 20 17 13T21 3M2 15q10 1 16-12M2 11q8 1 12-8M4 20 20 4",
    };
    rsx! { svg { class:"icon", view_box: "0 0 24 24", "aria-hidden": "true", stroke: "currentColor", stroke_width: "1.8",
        stroke_linecap: "round", stroke_linejoin:"round",
        fill: if matches!(name,"play"|"stop") {"currentColor"} else {"none"},
        path { d: "{path}" }
    } }
}

pub fn report<T>(mut status: Signal<String>, result: humfolio_core::Result<T>, locale: Locale) {
    use humfolio_core::ErrorCode::*;
    status.set(match result {
        Ok(_) => String::new(),
        Err(e) if locale == Locale::Zh => match e.code {
            MicDenied | DeviceLost => "请检查音频设备和麦克风权限，再试一次。".into(),
            NoVoice => "没听清哼唱，请靠近麦克风再录一次。".into(),
            ClipRange => "请录制或选择 5 到 120 秒的声音。".into(),
            NoteOverlap => "音符重叠了，试试先缩短相邻音符。".into(),
            UnsupportedAudio => "无法读取音频，请选择 WAV、MP3 或 M4A 文件。".into(),
            _ => e.message,
        },
        Err(e) => e.message,
    });
}

pub fn go(mut ctrl: Signal<AppController>, status: Signal<String>, page: StepPage) {
    let locale = ctrl.read().active_locale();
    report(status, ctrl.write().navigate(page), locale);
}

pub fn playback(
    mut ctrl: Signal<AppController>,
    status: Signal<String>,
    ui: &UiSnapshot,
    source: AuditionSource,
    label: &str,
) -> Element {
    let active = ui.is_playing && ui.audition_source == source;
    let locale = ui.cat.locale;
    let zh = locale == Locale::Zh;
    rsx! {
        button { class: "listen", aria_pressed: active,
            onclick: move |_| {
                let mut c = ctrl.write();
                let result = if active { c.stop_audio(); Ok(()) }
                    else if c.step==StepPage::Edit && source==AuditionSource::PianoGuide { c.play_melody_only() }
                    else { c.play_audible_preview(source) };
                report(status,result,locale);
            },
            if active {
                {icon("stop")} if zh {"停止"} else {"Stop"} " · {ui.playhead_sec:.1}s"
            } else { {icon("play")} "{label}" }
        }
    }
}

// Follow the playhead or the selected note beyond the first eight bars.
pub fn score_range(
    notes: &[ScoreNote],
    tick: Option<u64>,
    selected: Option<&str>,
    meter: Meter,
) -> (u64, u64) {
    let bar = meter.bar_ticks();
    let end = notes.last().map_or(bar, |n| n.onset_tick + n.duration_tick);
    let span = (end.div_ceil(bar).clamp(1, 8)) * bar;
    let focus = tick
        .or_else(|| {
            notes
                .iter()
                .find(|n| Some(n.event_id.as_str()) == selected)
                .map(|n| n.onset_tick)
        })
        .unwrap_or(0);
    let start = focus.min(end.saturating_sub(1)) / span * span;
    (start, start + span)
}

pub fn render_edit_step(
    mut ctrl: Signal<AppController>,
    mut status_msg: Signal<String>,
    mut show_rebeat: Signal<bool>,
    mut show_all_doubts: Signal<bool>,
    mut show_note_list: Signal<bool>,
    ui: &UiSnapshot,
) -> Element {
    let cat = &ui.cat;
    let locale = cat.locale;
    let is_zh = locale == Locale::Zh;
    let prefs_view = ui.prefs_view;
    let show_names = ui.show_names;
    let note_count = ui.draft_notes.len();
    let doubt_count = ui.doubt_ids.len();
    let est_sec = ui.draft_notes.last().map_or(0.0, |n| {
        humfolio_core::steady_tick_to_sec(n.onset_tick + n.duration_tick, ui.bpm.max(50))
    });
    let doubts_expanded = *show_all_doubts.read();
    let notes_expanded = *show_note_list.read();
    let key_c = KeySignature::C_MAJOR;
    let range = ui.score_range;
    let selected = ui
        .draft_notes
        .iter()
        .find(|n| Some(&n.event_id) == ui.selected_id.as_ref());
    let pitch = selected
        .map(|n| key_c.spell_pitch(n.pitch))
        .unwrap_or_default();
    rsx! {
        section {
            div { class: "heading",
                h1 { if is_zh {"听听主旋律"} else {"Review your melody"} }
                p { class: "subtitle", if is_zh {"对照原声，点选音符调整高低和长短。"} else {"Compare with your take. Select a note to adjust its pitch or length."} }
            }
            div { class: "panel",
                div { class: "row-between",
                    div { class: "controls",
                        {playback(ctrl,status_msg,ui,AuditionSource::PianoGuide,if is_zh {"试听主旋律"} else {"Play melody"})}
                        if ui.has_vocal_clip { {playback(ctrl,status_msg,ui,AuditionSource::VocalRaw,if is_zh {"听原声"} else {"Original"})} }
                    }
                    span { class: "muted", if is_zh {"{note_count} 个音符 · {est_sec:.1} 秒"} else {"{note_count} notes · {est_sec:.1} s"} }
                }
                div { class: "score-canvas",
                    if prefs_view == ScoreView::PitchRoll {
                        div { class: "pitch", title: if is_zh {"点选音符，按住 Shift 点击空白处插入音符"} else {"Select notes or Shift-click a rest to add a note"},
                            onclick: move |ev| {
                                let p=ev.element_coordinates();
                                let mut c = ctrl.write();
                                let result = if ev.modifiers().shift() {
                                    c.handle_score_pointer_click(p.x/780., p.y/220., range)
                                } else {
                                    c.select_score_note(p.x/780., range)
                                };
                                report(status_msg,result,locale);
                            },
                            dangerous_inner_html: "{ui.svg_markup}"
                        }
                    } else { div { dangerous_inner_html: "{ui.svg_markup}" } }
                }
                div { class: "controls edits",
                    button { disabled: note_count==0, onclick: move |_| { ctrl.write().select_adjacent_note(-1); }, "‹" }
                    strong { if selected.is_some() {"{pitch}"} else if is_zh {"选择音符"} else {"Select"} }
                    button { disabled: note_count==0, onclick: move |_| { ctrl.write().select_adjacent_note(1); }, "›" }
                    if selected.is_some() {
                        for (kind,label) in [(0,if is_zh {"降半音"} else {"Lower"}),(1,if is_zh {"升半音"} else {"Raise"}),(2,if is_zh {"缩短"} else {"Shorter"}),(3,if is_zh {"延长"} else {"Longer"})] {
                            button { onclick: move |_| {
                                let mut c=ctrl.write();
                                if let Some(event_id)=c.session.selected_event_id.clone() {
                                    let op=if kind<2 {EditOp::ShiftPitch {event_id,semitones:if kind==0 {-1} else {1}}}
                                    else {EditOp::ResizeDuration {event_id,delta_ticks:if kind==2 {-240} else {240}}};
                                    report(status_msg,c.apply_edit(op),locale);
                                }
                            }, "{label}" }
                        }
                        if ui.has_vocal_clip {
                            button { onclick: move |_| report(status_msg,ctrl.write().play_ab_compare_for_selected(),locale),
                                if is_zh {"对比单音"} else {"Compare note"}
                            }
                        }
                    }
                    button { class: "plain push", onclick: move |_| report(status_msg,ctrl.write().apply_edit(EditOp::Undo),locale), if is_zh {"撤销"} else {"Undo"} }
                    button { class: "plain", onclick: move |_| report(status_msg,ctrl.write().apply_edit(EditOp::Redo),locale), if is_zh {"重做"} else {"Redo"} }
                }
            }
            div { class: "row-between actions",
                button { class: "plain", onclick: move |_| go(ctrl,status_msg,StepPage::Record), {icon("back")} if is_zh {"返回哼唱"} else {"Back to recording"} }
                button { class: "primary large", disabled: note_count==0, onclick: move |_| go(ctrl,status_msg,StepPage::Arrange), if is_zh {"选择配器"} else {"Choose instruments"} {icon("next")} }
            }
            details { class: "options",
                summary { if is_zh {"更多编辑与乐谱设置"} else {"More editing and score tools"} }
                p { class:"muted", if is_zh {"在音高图上按住 Shift 点击空白处可插入音符。"} else {"Shift-click a rest in the pitch roll to add a note."} }
                div { class: "controls",
                    button { onclick: move |_| ctrl.write().switch_view(if prefs_view==ScoreView::PitchRoll {ScoreView::Staff} else {ScoreView::PitchRoll}),
                        if prefs_view==ScoreView::PitchRoll { if is_zh {"五线谱"} else {"Staff"} } else if is_zh {"音高图"} else {"Pitch roll"}
                    }
                    button { onclick: move |_| ctrl.write().toggle_note_names(), if show_names { if is_zh {"隐藏音名"} else {"Hide names"} } else if is_zh {"显示音名"} else {"Show names"} }
                }
                // Compact doubt summary bar (collapsed list by default when crowded)
                if !ui.doubt_ids.is_empty() {
                    div { class: "doubt-bar",
                        strong {
                            if is_zh { "待确认音符：{doubt_count} 处" } else { "Flagged notes: {doubt_count}" }
                        }
                        button {
                            onclick: move |_| {
                                if let Some(id) = ctrl.write().select_next_doubt() {
                                    status_msg.set(if is_zh {
                                        format!("已定位待确认音符：{id}")
                                    } else {
                                        format!("Selected flagged note {id}")
                                    });
                                }
                            },
                            if is_zh { "定位下一处" } else { "Next Flagged" }
                        }
                        button {
                            onclick: move |_| match ctrl.write().confirm_all_doubts() {
                                Ok(n) => status_msg.set(if is_zh {
                                    format!("已全部确认 {n} 处疑点音符")
                                } else {
                                    format!("Confirmed {n} flagged notes")
                                }),
                                Err(e) => status_msg.set(format!("{e}")),
                            },
                            if is_zh { "✓ 全部确认" } else { "✓ Confirm All" }
                        }
                        button {
                            onclick: move |_| show_all_doubts.set(!doubts_expanded),
                            if doubts_expanded {
                                if is_zh { "收起列表" } else { "Hide List" }
                            } else if is_zh {
                                "展开疑点列表"
                            } else {
                                "Show Flagged List"
                            }
                        }
                        if doubts_expanded {
                            div { class: "note-chips", style: "width: 100%;",
                                for did in ui.doubt_ids.iter() {
                                    {
                                        let id_clone = did.clone();
                                        let is_sel = ui.selected_id.as_deref() == Some(id_clone.as_str());
                                        let note_label = ui
                                            .draft_notes
                                            .iter()
                                            .find(|n| n.event_id == id_clone)
                                            .map_or_else(|| id_clone.clone(), |n| format!("{} · {}", key_c.spell_pitch(n.pitch), n.event_id));
                                        rsx! {
                                            button {
                                                class: if is_sel { "chip active" } else { "chip" },
                                                onclick: move |_| ctrl.write().session.selected_event_id = Some(id_clone.clone()),
                                                "{note_label}"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                div { class: "controls",
                    button {
                        onclick: move |_| {
                            let eid = ctrl.read().session.selected_event_id.clone();
                            if let Some(eid) = eid {
                                let split_t = ctrl.read().current_snapshot().ok()
                                    .and_then(|s| s.drafts.into_iter().find(|d| Some(&d.draft_id) == s.project.active_draft_id.as_ref()))
                                    .and_then(|d| d.notes.into_iter().find(|n| n.event_id == eid))
                                    .map(|n| n.onset_tick + n.duration_tick / 2);
                                if let Some(st) = split_t {
                                    let suffix: String = Uuid::new_v4().simple().to_string().chars().take(6).collect();
                                    if let Err(e) = ctrl.write().apply_edit(EditOp::SplitNote {
                                        event_id: eid,
                                        split_tick: st,
                                        new_event_id: format!("sp_{suffix}"),
                                    }) {
                                        status_msg.set(format!("{e}"));
                                    }
                                }
                            }
                        },
                        if is_zh { "拆分" } else { "Split" }
                    }
                    button {
                        disabled: ui.multi_sel.len() < 2,
                        onclick: move |_| {
                            let ids: Vec<String> = ctrl.read().multi_selected_ids.iter().cloned().collect();
                            let res = ctrl.write().apply_edit(EditOp::BatchMergeNotes { event_ids: ids });
                            match res {
                                Ok(_) => ctrl.write().multi_selected_ids.clear(),
                                Err(e) => status_msg.set(format!("{e}")),
                            }
                        },
                        if is_zh { "合并所选 ({ui.multi_sel.len()})" } else { "Batch Merge ({ui.multi_sel.len()})" }
                    }
                    button {
                        onclick: move |_| {
                            let eid = ctrl.read().session.selected_event_id.clone();
                            if let Some(eid) = eid {
                                if let Err(e) = ctrl.write().apply_edit(EditOp::ConfirmDoubt { event_id: eid }) {
                                    status_msg.set(format!("{e}"));
                                }
                            }
                        },
                        if is_zh { "✓ 确认此音" } else { "Keep Vocal" }
                    }
                    button {
                        onclick: move |_| {
                            let eid = ctrl.read().session.selected_event_id.clone();
                            if let Some(eid) = eid {
                                if let Err(e) = ctrl.write().apply_edit(EditOp::DeleteNote { event_id: eid }) {
                                    status_msg.set(format!("{e}"));
                                }
                            }
                        },
                        if is_zh { "删除" } else { "Delete" }
                    }
                    button {
                        onclick: move |_| show_rebeat.set(true),
                        if is_zh { "拍号 / 调性…" } else { "Meter / Key…" }
                    }
                    button {
                        onclick: move |_| show_note_list.set(!notes_expanded),
                        if notes_expanded {
                            if is_zh { "收起音符列表" } else { "Hide Note Chips" }
                        } else if is_zh {
                            "展开音符列表 ({note_count})"
                        } else {
                            "Note List ({note_count})"
                        }
                    }
                }

                if notes_expanded {
                    div { class: "note-chips",
                        for (index,n) in ui.draft_notes.iter().enumerate() {
                            {
                                let nid = n.event_id.clone();
                                let nid2 = n.event_id.clone();
                                let is_sel = ui.selected_id.as_deref() == Some(nid.as_str());
                                let is_multi = ui.multi_sel.contains(&nid);
                                let pitch_name = key_c.spell_pitch(n.pitch);
                                rsx! {
                                    button {
                                        class: if is_sel { "chip active" } else if is_multi { "chip multi" } else { "chip" },
                                        onclick: move |ev| {
                                            let mut c = ctrl.write();
                                            if ev.modifiers().shift() {
                                                if !c.multi_selected_ids.remove(&nid2) {
                                                    c.multi_selected_ids.insert(nid2.clone());
                                                }
                                            } else {
                                                c.multi_selected_ids.clear();
                                                c.multi_selected_ids.insert(nid2.clone());
                                                c.session.selected_event_id = Some(nid2.clone());
                                            }
                                        },
                                        "{index+1} · {pitch_name}"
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

pub fn render_export_step(
    mut ctrl: Signal<AppController>,
    mut status_msg: Signal<String>,
    ui: &UiSnapshot,
) -> Element {
    let zh = ui.cat.locale == Locale::Zh;
    let style = crate::arrange_view::style_label(ui.active_style, ui.cat.locale);
    let lead = crate::arrange_view::lead_label(ui.lead_timbre, ui.cat.locale);
    rsx! {
        section { class: "delivery",
            h1 { if zh {"导出音频"} else {"Export audio"} }
            p { class: "subtitle", if zh {"再听一遍，确认后保存到本机。"} else {"Listen once more before saving to this device."} }
            div { class: "panel",
                div { class: "file-icon", {icon("music")} }
                h2 { "{style} · {lead}" }
                p { class: "muted", if zh {"乐器主旋律与伴奏 · 不含哼唱原声"} else {"Lead instrument and backing, without vocal"} }
                p { class: "muted", "WAV · 48 kHz · 24 bit · " if zh {"立体声"} else {"Stereo"} }
                if ui.has_active_backing {
                    {playback(ctrl,status_msg,ui,AuditionSource::PianoGuide,if zh {"试听成品"} else {"Listen"})}
                } else {
                    p { class: "warn-bar", if zh {"请返回编曲，取消至少一条伴奏轨的静音。"} else {"Unmute a backing track in Arrange."} }
                }
            }
            div { class: "row-between actions",
                button { class: "plain", onclick: move |_| go(ctrl,status_msg,StepPage::Arrange), {icon("back")} if zh {"返回编曲"} else {"Back to arrangement"} }
                button { class: "primary large", disabled: !ui.has_active_backing,
                    onclick: move |_| export_with_dialog(&mut ctrl,&mut status_msg,ExportFormat::WavSong,"humfolio.wav","wav"),
                    {icon("download")} if zh {"导出 WAV 音频"} else {"Export WAV"}
                }
            }
            details { class: "options",
                summary { if zh {"其他导出选项"} else {"Other formats"} }
                div { class: "controls",
                    button { disabled: !ui.has_active_backing, onclick: move |_| export_with_dialog(&mut ctrl,&mut status_msg,ExportFormat::WavBacking,"humfolio-backing.wav","wav"), "{ui.cat.export_pure_backing}" }
                    if ui.has_vocal_clip && ui.playback_mode == PlaybackMode::FollowVocal && ui.has_reliable_beat_map {
                        button { disabled: !ui.has_active_backing, onclick: move |_| export_with_dialog(&mut ctrl,&mut status_msg,ExportFormat::WavMix,"humfolio-mix.wav","wav"), "{ui.cat.export_vocal_mix}" }
                    }
                    button { onclick: move |_| export_with_dialog(&mut ctrl,&mut status_msg,ExportFormat::Midi,"humfolio.mid","mid"), "MIDI" }
                    button { onclick: move |_| export_with_dialog(&mut ctrl,&mut status_msg,ExportFormat::Pdf,"humfolio.pdf","pdf"), "PDF" }
                    button { onclick: move |_| export_with_dialog(&mut ctrl,&mut status_msg,ExportFormat::MusicXml,"humfolio.musicxml","musicxml"), "MusicXML" }
                }
            }
        }
    }
}
