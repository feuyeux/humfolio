#![forbid(unsafe_code)]

//! Modular Dioxus Desktop step views (`Record`, `Edit`, `Arrange`, `Export`) and modals.

use std::collections::BTreeSet;

use dioxus::prelude::*;
use humfolio_audio::{AudioDeviceInfo, AuditionSource};
use humfolio_core::{
    ArrangeDensity, ArrangementTrack, BackingTrackSpec, ChordSlot, ChordSymbol, EditOp,
    ExportFormat, HarmonyFlavor, LeadTimbre, Locale, MessageCatalog, Meter, PlaybackMode, Project,
    ScoreNote, ScoreView, Style,
};
use humfolio_desktop::{AppController, RecordingFeedback, StepPage};
use humfolio_infer::TranscriptionSensitivity;
use uuid::Uuid;

use crate::modals::{export_with_dialog, ScoreSettings};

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
    pub tempo_tapped: bool,
    pub selected_input_device: Option<String>,
    pub input_devices: Vec<AudioDeviceInfo>,
    pub bpm: u16,
    pub score_settings: ScoreSettings,
    pub recording_meter: Option<Meter>,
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
    pub harmony_flavor: HarmonyFlavor,
    pub selected_instrumentation: Vec<BackingTrackSpec>,
    pub variation_counter: u32,
    pub chord_palette: Vec<ChordSymbol>,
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

pub fn microphone_help(locale: Locale) -> &'static str {
    match locale {
        Locale::Zh if cfg!(target_os = "macos") =>
            "未收到声音。请在「系统设置 → 隐私与安全性 → 麦克风」允许 Humfolio，并在录音设置中检查输入设备。",
        Locale::Zh => "未收到声音。请检查麦克风权限和录音设置中的输入设备。",
        _ if cfg!(target_os = "macos") =>
            "No input. Allow Humfolio in System Settings → Privacy & Security → Microphone and check the input device in recording settings.",
        _ => "No input. Check microphone permissions and the device in recording settings.",
    }
}

pub fn report<T>(mut status: Signal<String>, result: humfolio_core::Result<T>, locale: Locale) {
    use humfolio_core::ErrorCode::*;
    status.set(match result {
        Ok(_) => String::new(),
        Err(e) if e.code == MicDenied => microphone_help(locale).into(),
        Err(e) if locale == Locale::Zh => match e.code {
            DeviceLost => "音频设备已断开，请重新连接或选择其他设备。".into(),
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

pub fn preference_warning(mut ctrl: Signal<AppController>, locale: Locale) -> Element {
    let zh = locale == Locale::Zh;
    rsx! {
        if ctrl.read().preferences_unsaved() {
            div { class: "status", role: "alert",
                span {
                    if zh { "设置未能保存，重启后可能丢失。请检查磁盘空间和写入权限。" }
                    else { "Settings could not be saved for the next launch. Check free space and write permissions." }
                }
                button { onclick: move |_| ctrl.write().save_preferences(),
                    if zh { "重试保存" } else { "Retry save" }
                }
            }
        }
    }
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
    mut pending_score: Signal<Option<ScoreSettings>>,
    mut show_all_doubts: Signal<bool>,
    mut show_note_list: Signal<bool>,
    ui: &UiSnapshot,
) -> Element {
    let cat = &ui.cat;
    let locale = cat.locale;
    let is_zh = locale == Locale::Zh;
    let prefs_view = ui.prefs_view;
    let score_settings = ui.score_settings;
    let meter = score_settings.meter;
    let key_sig = score_settings.key_sig;
    let show_names = ui.show_names;
    let note_count = ui.draft_notes.len();
    let doubt_count = ui.doubt_ids.len();
    let est_sec = ui.draft_notes.last().map_or(0.0, |n| {
        humfolio_core::steady_tick_to_sec(n.onset_tick + n.duration_tick, ui.bpm.max(50))
    });
    let doubts_expanded = *show_all_doubts.read();
    let notes_expanded = *show_note_list.read();
    let range = ui.score_range;
    let notes = &ui.draft_notes;
    let index = notes
        .iter()
        .position(|n| Some(&n.event_id) == ui.selected_id.as_ref());
    let selected = index.map(|i| &notes[i]);
    let previous = index.and_then(|i| i.checked_sub(1)).map(|i| &notes[i]);
    let next = index.and_then(|i| notes.get(i + 1));
    let pitch = selected
        .map(|n| key_sig.spell_pitch(n.pitch))
        .unwrap_or_default();
    let count = ui.multi_sel.len();
    let first_pitch = notes
        .iter()
        .find(|n| ui.multi_sel.contains(&n.event_id))
        .map(|n| key_sig.spell_pitch(n.pitch))
        .unwrap_or_default();
    let split_at = selected.map(|n| n.onset_tick + n.duration_tick / 2);
    let can_extend = selected.is_some_and(|n| {
        next.is_none_or(|right| n.onset_tick + n.duration_tick + 120 <= right.onset_tick)
    });
    let prev_ids = previous
        .zip(selected)
        .map(|(a, b)| vec![a.event_id.clone(), b.event_id.clone()]);
    let next_ids = selected
        .zip(next)
        .map(|(a, b)| vec![a.event_id.clone(), b.event_id.clone()]);
    let chip_notes = notes_expanded.then(|| std::rc::Rc::new(notes.clone()));
    rsx! {
        section {
            div { class: "heading",
                h1 { if is_zh {"听听主旋律"} else {"Review your melody"} }
                p { class: "subtitle", if is_zh {"点选音符来调整或合并。按住 Shift 点击另一个音符，连续选择一段。"} else {"Select a note to edit or merge. Shift-click another note to select a range."} }
            }
            div { class: "panel",
                div { class: "row-between",
                    div { class: "controls",
                        {playback(ctrl,status_msg,ui,AuditionSource::PianoGuide,if is_zh {"试听主旋律"} else {"Play melody"})}
                        if ui.has_vocal_clip { {playback(ctrl,status_msg,ui,AuditionSource::VocalRaw,if is_zh {"听原声"} else {"Original"})} }
                    }
                    span { class: "muted", if is_zh {"{note_count} 个音符 · {est_sec:.1} 秒 · {ui.bpm} BPM"} else {"{note_count} notes · {est_sec:.1} s · {ui.bpm} BPM"} }
                }
                div { class: "score-canvas",
                    if prefs_view == ScoreView::PitchRoll {
                        div { class: "pitch", title: if is_zh {"Shift 点选另一个音符可连选，点空白处可插入"} else {"Shift-click a note to extend or a rest to insert"},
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
                    if count > 1 {
                        strong { if is_zh {"已选 {count} 音"} else {"{count} selected"} }
                        button { class: "primary", onclick: move |_| {
                            let event_ids = ctrl.read().multi_selected_ids.iter().cloned().collect();
                            report(status_msg,ctrl.write().apply_edit(EditOp::BatchMergeNotes { event_ids }), locale);
                        }, if is_zh {"合并所选 · 保留 {first_pitch}"} else {"Merge · keep {first_pitch}"} }
                        button { class: "plain", onclick: move |_| {
                            let mut c = ctrl.write();
                            if let Some(id) = c.session.selected_event_id.clone() { c.select_note(&id); }
                        }, if is_zh {"取消多选"} else {"Clear range"} }
                    } else {
                        button { disabled: note_count==0 || index==Some(0), onclick: move |_| { ctrl.write().select_adjacent_note(-1); }, "‹" }
                        strong { if selected.is_some() {"{pitch}"} else if is_zh {"选择音符"} else {"Select"} }
                        button { disabled: note_count==0 || (index.is_some() && next.is_none()), onclick: move |_| { ctrl.write().select_adjacent_note(1); }, "›" }
                        for (kind,label) in [(0,if is_zh {"降半音"} else {"Lower"}),(1,if is_zh {"升半音"} else {"Raise"}),(2,if is_zh {"缩短"} else {"Shorter"}),(3,if is_zh {"延长"} else {"Longer"})] {
                            button {
                                disabled: selected.is_none() || (kind==2 && selected.is_some_and(|n| n.duration_tick<=120)) || (kind==3 && !can_extend),
                                onclick: move |_| {
                                    let mut c=ctrl.write();
                                    if let Some(event_id)=c.session.selected_event_id.clone() {
                                        let op=if kind<2 {EditOp::ShiftPitch {event_id,semitones:if kind==0 {-1} else {1}}}
                                        else {EditOp::ResizeDuration {event_id,delta_ticks:if kind==2 {-120} else {120}}};
                                        report(status_msg,c.apply_edit(op),locale);
                                    }
                                }, "{label}"
                            }
                        }
                    }
                    if ui.has_vocal_clip && selected.is_some() {
                        button { onclick: move |_| report(status_msg,ctrl.write().play_ab_compare_for_selected(),locale),
                            if count>1 { if is_zh {"对比选段"} else {"Compare range"} }
                            else if is_zh {"对比单音"} else {"Compare note"}
                        }
                    }
                    button { class: "plain push", onclick: move |_| report(status_msg,ctrl.write().apply_edit(EditOp::Undo),locale), if is_zh {"撤销"} else {"Undo"} }
                    button { class: "plain", onclick: move |_| report(status_msg,ctrl.write().apply_edit(EditOp::Redo),locale), if is_zh {"重做"} else {"Redo"} }
                }
                if count <= 1 {
                    div { class: "controls edits merge-row",
                        for (label, ids) in [(if is_zh {"与前音合并"} else {"Merge previous"},prev_ids),(if is_zh {"与后音合并"} else {"Merge next"},next_ids)] {
                            button { class: "listen", disabled: ids.is_none(), onclick: move |_| {
                                if let Some(event_ids) = ids.clone() {
                                    report(status_msg,ctrl.write().apply_edit(EditOp::BatchMergeNotes {event_ids}),locale);
                                }
                            }, "{label}" }
                        }
                        button { disabled: selected.is_none_or(|n| n.duration_tick<2),
                            onclick: move |_| {
                                let mut c=ctrl.write();
                                if let Some(event_id)=c.session.selected_event_id.clone() {
                                    if let Some(tick) = split_at {
                                        report(status_msg,c.apply_edit(EditOp::SplitNote {
                                            event_id, split_tick:tick, new_event_id: format!("sp_{}",Uuid::new_v4().simple()),
                                        }),locale);
                                    }
                                }
                            },
                            if is_zh {"等分为两音"} else {"Split in half"}
                        }
                        button { disabled: selected.is_none(), onclick: move |_| {
                            let mut c=ctrl.write();
                            if let Some(event_id)=c.session.selected_event_id.clone() {
                                report(status_msg,c.apply_edit(EditOp::DeleteNote { event_id }),locale);
                            }
                        }, if is_zh {"删除"} else {"Delete"} }
                        span { class: "muted", if is_zh {"合并保留前音音高，填满中间休止。"} else {"Merging keeps the first pitch and fills gaps."} }
                    }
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
                                            .map_or_else(|| id_clone.clone(), |n| format!("{} · {}", key_sig.spell_pitch(n.pitch), n.event_id));
                                        rsx! {
                                            button {
                                                class: if is_sel { "chip active" } else { "chip" },
                                                onclick: move |_| ctrl.write().select_note(&id_clone),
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
                                if let Err(e) = ctrl.write().apply_edit(EditOp::ConfirmDoubt { event_id: eid }) {
                                    status_msg.set(format!("{e}"));
                                }
                            }
                        },
                        if is_zh { "✓ 确认此音" } else { "Keep Vocal" }
                    }
                    button {
                        onclick: move |_| pending_score.set(Some(score_settings)),
                        "{meter.beats_per_bar()}/4 · "
                        if is_zh { "拍号 / 弱起 / 调性…" } else { "Meter / Pickup / Key…" }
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
                                let chip_notes = chip_notes.clone();
                                let is_sel = ui.selected_id.as_deref() == Some(nid.as_str());
                                let is_multi = ui.multi_sel.contains(&nid);
                                let pitch_name = key_sig.spell_pitch(n.pitch);
                                rsx! {
                                    button {
                                        class: if is_sel { "chip active" } else if is_multi { "chip multi" } else { "chip" },
                                        onclick: move |ev| {
                                            let mut c = ctrl.write();
                                            if ev.modifiers().shift() {
                                                if let Some(notes) = &chip_notes { c.extend_note_selection(notes,index); }
                                            } else {
                                                c.select_note(&nid);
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
    let style = crate::arrange_labels::style_label(ui.active_style, ui.cat.locale);
    let lead = crate::arrange_labels::lead_label(ui.lead_timbre, ui.cat.locale);
    let band: String = ui
        .selected_instrumentation
        .iter()
        .map(|s| crate::arrange_labels::role_label(s.role, ui.cat.locale))
        .collect::<Vec<_>>()
        .join(" · ");
    rsx! {
        section { class: "delivery",
            h1 { if zh {"导出音频"} else {"Export audio"} }
            p { class: "subtitle", if zh {"再听一遍，确认后保存到本机。"} else {"Listen once more before saving to this device."} }
            div { class: "panel",
                div { class: "file-icon", {icon("music")} }
                h2 { "{style} · {lead}" }
                if !band.is_empty() {
                    p { class: "muted", if zh {"伴奏配器：{band}"} else {"Backing: {band}"} }
                }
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
