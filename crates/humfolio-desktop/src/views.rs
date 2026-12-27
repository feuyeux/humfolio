#![forbid(unsafe_code)]

//! Modular Dioxus Desktop step views (`Record`, `Edit`, `Arrange`, `Export`) and modals.

use std::collections::BTreeSet;

use dioxus::prelude::*;
use humfolio_audio::{AudioDeviceInfo, AuditionSource};
use humfolio_core::{
    ArrangeDensity, ArrangementTrack, ChordSlot, EditOp, ExportFormat, KeySignature, LeadTimbre,
    Locale, MessageCatalog, Meter, PlaybackMode, Project, ScoreNote, ScoreView, Style,
};
use humfolio_desktop::{AppController, RecordingFeedback};
use humfolio_infer::TranscriptionSensitivity;
use uuid::Uuid;

use crate::modals::export_with_dialog;

/// View model projected from `AppController` for a single render frame.
pub struct UiSnapshot {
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

pub fn render_edit_step(
    mut ctrl: Signal<AppController>,
    mut status_msg: Signal<String>,
    mut show_rebeat: Signal<bool>,
    mut show_all_doubts: Signal<bool>,
    mut show_note_list: Signal<bool>,
    ui: &UiSnapshot,
) -> Element {
    let cat = &ui.cat;
    let is_zh = cat.locale == Locale::Zh;
    let prefs_view = ui.prefs_view;
    let show_names = ui.show_names;
    let note_count = ui.draft_notes.len();
    let doubt_count = ui.doubt_ids.len();
    let est_sec = ui.draft_notes.last().map_or(0.0, |n| {
        humfolio_core::steady_tick_to_sec(n.onset_tick + n.duration_tick, ui.bpm.max(50))
    });
    let doubts_expanded = *show_all_doubts.read();
    let notes_expanded = *show_note_list.read();
    let lead_style = ui.active_style;
    let key_c = KeySignature::C_MAJOR;

    rsx! {
        section { class: "card",
            // Hero confirmation header: makes it unmistakably clear this is the Lead Melody Confirmation step
            div { class: "melody-hero",
                div {
                    div { class: "melody-hero-title",
                        if is_zh { "主旋律已从人声生成，请试听并确认" } else { "Lead Melody Generated — Listen & Confirm" }
                    }
                    div { class: "melody-hero-meta",
                        if is_zh {
                            "共 {note_count} 个音符 · 约 {est_sec:.1} 秒 · {doubt_count} 处待确认（可先直接试听乐器主旋律，再决定是否微调）"
                        } else {
                            "{note_count} notes · ~{est_sec:.1}s · {doubt_count} flagged (listen with lead instrument before locking)"
                        }
                    }
                }
                div { class: "controls", style: "margin: 0;",
                    button {
                        onclick: move |_| {
                            ctrl.write().stop_audio();
                            ctrl.write().step = humfolio_desktop::StepPage::Record;
                        },
                        if is_zh { "← 返回重录/转谱" } else { "← Back to Record" }
                    }
                    button {
                        class: "primary",
                        disabled: note_count == 0,
                        onclick: move |_| match ctrl.write().lock_and_arrange(lead_style, 41) {
                            Ok((m, _)) => status_msg.set(if is_zh {
                                format!("已确认主旋律 v{}，正在进入编曲", m.version_no())
                            } else {
                                format!("Confirmed lead melody v{} — opening Arrange", m.version_no())
                            }),
                            Err(e) => status_msg.set(format!("{e}")),
                        },
                        if is_zh { "✓ 确认主旋律并进入编曲" } else { "✓ Confirm Melody & Arrange" }
                    }
                }
            }

            // Playback / audition & view controls
            div { class: "controls",
                select {
                    aria_label: "Lead Melody Timbre",
                    value: match ui.lead_timbre {
                        LeadTimbre::Piano => "piano",
                        LeadTimbre::ElectricPiano => "electric_piano",
                        LeadTimbre::Strings => "strings",
                        LeadTimbre::Flute => "flute",
                    },
                    onchange: move |ev| {
                        let next = match ev.value().as_str() {
                            "electric_piano" => LeadTimbre::ElectricPiano,
                            "strings" => LeadTimbre::Strings,
                            "flute" => LeadTimbre::Flute,
                            _ => LeadTimbre::Piano,
                        };
                        ctrl.write().lead_timbre = next;
                    },
                    option { value: "piano", selected: ui.lead_timbre == LeadTimbre::Piano, if is_zh { "音色：钢琴" } else { "Timbre: Piano" } }
                    option { value: "electric_piano", selected: ui.lead_timbre == LeadTimbre::ElectricPiano, if is_zh { "音色：电钢" } else { "Timbre: E-Piano" } }
                    option { value: "strings", selected: ui.lead_timbre == LeadTimbre::Strings, if is_zh { "音色：弦乐" } else { "Timbre: Strings" } }
                    option { value: "flute", selected: ui.lead_timbre == LeadTimbre::Flute, if is_zh { "音色：长笛" } else { "Timbre: Flute" } }
                }
                button {
                    onclick: move |_| {
                        if let Err(e) = ctrl.write().play_audible_preview(AuditionSource::VocalRaw) {
                            status_msg.set(format!("{e}"));
                        }
                    },
                    if is_zh { "▶ 听原声" } else { "▶ Listen Vocal" }
                }
                button {
                    class: "primary",
                    onclick: move |_| {
                        if let Err(e) = ctrl.write().play_melody_only() {
                            status_msg.set(format!("{e}"));
                        }
                    },
                    if is_zh { "▶ 听生成的主旋律" } else { "▶ Listen Melody" }
                }
                button {
                    onclick: move |_| {
                        if let Err(e) = ctrl.write().play_ab_compare_for_selected() {
                            status_msg.set(format!("{e}"));
                        } else {
                            status_msg.set(if is_zh {
                                "正在对比选中音符（原声 → 220ms → 旋律音色）".into()
                            } else {
                                "Playing A/B compare (Vocal -> 220ms -> Lead)".into()
                            });
                        }
                    },
                    if is_zh { "⇆ 单音 A/B 对比" } else { "⇆ A/B Compare" }
                }
                button {
                    onclick: move |_| ctrl.write().stop_audio(),
                    if is_zh { "⏹ 停止" } else { "⏹ Stop" }
                }
                button {
                    onclick: move |_| {
                        let next = if prefs_view == ScoreView::PitchRoll { ScoreView::Staff } else { ScoreView::PitchRoll };
                        ctrl.write().switch_view(next);
                    },
                    if prefs_view == ScoreView::PitchRoll {
                        if is_zh { "五线谱视图" } else { "Staff View" }
                    } else if is_zh {
                        "音高卷帘视图"
                    } else {
                        "PitchRoll View"
                    }
                }
                button {
                    onclick: move |_| ctrl.write().toggle_note_names(),
                    if show_names {
                        if is_zh { "隐藏音名" } else { "Hide A-G" }
                    } else if is_zh {
                        "显示音名"
                    } else {
                        "Show A-G"
                    }
                }
                span { class: "kbd-hint",
                    if ui.is_playing {
                        if is_zh { "播放中 {ui.playhead_sec:.1}s" } else { "Playing {ui.playhead_sec:.1}s" }
                    } else if is_zh {
                        "空格：试听/停止 · ←/→：选音 · Cmd+Z：撤销"
                    } else {
                        "Space: Play/Stop · ←/→: Note · Cmd+Z: Undo"
                    }
                }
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

            div {
                class: "score-canvas score-interactive",
                title: if is_zh { "点击音符选中，点击空白处插入四分音符" } else { "Click a note to select or click empty rest to insert a quarter note" },
                onclick: move |ev| {
                    let coords = ev.element_coordinates();
                    let xr = (coords.x / 780.0).clamp(0.0, 1.0);
                    let yr = (coords.y / 220.0).clamp(0.0, 1.0);
                    match ctrl.write().handle_score_pointer_click(xr, yr, (0, 15_360)) {
                        Ok(Some(id)) => status_msg.set(if is_zh {
                            format!("已选中/插入音符：{id}")
                        } else {
                            format!("Selected / inserted note {id}")
                        }),
                        Ok(None) => {}
                        Err(e) => status_msg.set(format!("{e}")),
                    }
                },
                dangerous_inner_html: "{ui.svg_markup}"
            }

            // Compact note editing toolbar directly below the canvas
            div { class: "controls",
                button {
                    onclick: move |_| {
                        if let Some(id) = ctrl.write().select_adjacent_note(-1) {
                            status_msg.set(if is_zh { format!("已选中：{id}") } else { format!("Selected {id}") });
                        }
                    },
                    if is_zh { "← 上一音" } else { "Prev Note" }
                }
                button {
                    onclick: move |_| {
                        if let Some(id) = ctrl.write().select_adjacent_note(1) {
                            status_msg.set(if is_zh { format!("已选中：{id}") } else { format!("Selected {id}") });
                        }
                    },
                    if is_zh { "下一音 →" } else { "Next Note" }
                }
                button {
                    onclick: move |_| {
                        let eid = ctrl.read().session.selected_event_id.clone();
                        if let Some(eid) = eid {
                            if let Err(e) = ctrl.write().apply_edit(EditOp::ShiftPitch { event_id: eid, semitones: -1 }) {
                                status_msg.set(format!("{e}"));
                            }
                        }
                    },
                    if is_zh { "降半音" } else { "-1 st" }
                }
                button {
                    onclick: move |_| {
                        let eid = ctrl.read().session.selected_event_id.clone();
                        if let Some(eid) = eid {
                            if let Err(e) = ctrl.write().apply_edit(EditOp::ShiftPitch { event_id: eid, semitones: 1 }) {
                                status_msg.set(format!("{e}"));
                            }
                        }
                    },
                    if is_zh { "升半音" } else { "+1 st" }
                }
                button {
                    onclick: move |_| {
                        let eid = ctrl.read().session.selected_event_id.clone();
                        if let Some(eid) = eid {
                            if let Err(e) = ctrl.write().apply_edit(EditOp::ResizeDuration { event_id: eid, delta_ticks: -240 }) {
                                status_msg.set(format!("{e}"));
                            }
                        }
                    },
                    if is_zh { "缩短" } else { "Shorten" }
                }
                button {
                    onclick: move |_| {
                        let eid = ctrl.read().session.selected_event_id.clone();
                        if let Some(eid) = eid {
                            if let Err(e) = ctrl.write().apply_edit(EditOp::ResizeDuration { event_id: eid, delta_ticks: 240 }) {
                                status_msg.set(format!("{e}"));
                            }
                        }
                    },
                    if is_zh { "延长" } else { "Extend" }
                }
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
                    onclick: move |_| {
                        if let Err(e) = ctrl.write().apply_edit(EditOp::Undo) {
                            status_msg.set(format!("{e}"));
                        }
                    },
                    if is_zh { "撤销" } else { "Undo" }
                }
                button {
                    onclick: move |_| {
                        if let Err(e) = ctrl.write().apply_edit(EditOp::Redo) {
                            status_msg.set(format!("{e}"));
                        }
                    },
                    if is_zh { "重做" } else { "Redo" }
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
                    for n in ui.draft_notes.iter() {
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
                                    "{pitch_name} · {nid}"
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
    let cat = &ui.cat;
    rsx! {
        section { class: "card",
            h2 { "{cat.step_export}" }
            if !ui.has_active_backing {
                div { class: "warn-bar", "All backing tracks are muted: unmute at least one track in Arrange to export WAV audio." }
            }
            div { class: "controls",
                button {
                    class: "primary",
                    onclick: move |_| export_with_dialog(&mut ctrl, &mut status_msg, ExportFormat::Pdf, "humfolio-score.pdf", "pdf"),
                    "{cat.export_print_pdf}"
                }
                button {
                    onclick: move |_| export_with_dialog(&mut ctrl, &mut status_msg, ExportFormat::MusicXml, "humfolio-score.musicxml", "musicxml"),
                    "MusicXML 4.0"
                }
                button {
                    onclick: move |_| export_with_dialog(&mut ctrl, &mut status_msg, ExportFormat::Midi, "humfolio-song.mid", "mid"),
                    "Standard MIDI (480 PPQ)"
                }
                button {
                    disabled: !ui.has_active_backing,
                    onclick: move |_| export_with_dialog(&mut ctrl, &mut status_msg, ExportFormat::WavBacking, "humfolio-backing.wav", "wav"),
                    "{cat.export_pure_backing} (48kHz/24-bit)"
                }
                button {
                    disabled: !ui.has_active_backing || ui.playback_mode != PlaybackMode::FollowVocal || !ui.has_reliable_beat_map,
                    onclick: move |_| export_with_dialog(&mut ctrl, &mut status_msg, ExportFormat::WavMix, "humfolio-mix.wav", "wav"),
                    "{cat.export_vocal_mix}"
                }
            }
        }
    }
}
