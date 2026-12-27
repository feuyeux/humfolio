#![forbid(unsafe_code)]

//! Modular Dioxus Desktop step views (`Record`, `Edit`, `Arrange`, `Export`) and modals.

use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};

use dioxus::prelude::*;
use humfolio_audio::{AudioDeviceInfo, AuditionSource};
use humfolio_core::{
    ArrangementTrack, ChordSlot, EditOp, ExportFormat, KeyMode, KeySignature, MessageCatalog,
    Meter, OverlapResolution, PlaybackMode, Project, ScoreNote, ScoreView, Style,
};
use humfolio_desktop::{AppController, StepPage};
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
    pub rec_rms: f32,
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
    pub playback_mode: PlaybackMode,
    pub has_reliable_beat_map: bool,
    pub saved_projects: Vec<Project>,
    pub diag_json: String,
}

pub fn render_record_step(
    mut ctrl: Signal<AppController>,
    mut status_msg: Signal<String>,
    save_title_input: Signal<String>,
    ui: &UiSnapshot,
) -> Element {
    let cat = &ui.cat;
    let cur_meter = ui.meter;
    let rms_pct = (f64::from(ui.rec_rms) * 260.0).clamp(4.0, 100.0);
    let selected_dev = ui.selected_input_device.clone().unwrap_or_default();

    rsx! {
        section { class: "card",
            h2 { "{cat.step_record}" }
            div { class: "controls",
                if !ui.is_recording {
                    button {
                        class: "primary",
                        onclick: move |_| match ctrl.write().start_recording() {
                            Ok(()) => status_msg.set("Recording... (>= 5s)".into()),
                            Err(e) => status_msg.set(format!("{e}")),
                        },
                        "{cat.start_recording}"
                    }
                } else {
                    button {
                        class: "danger",
                        onclick: move |_| match ctrl.write().stop_recording() {
                            Ok(d) => status_msg.set(format!("Captured {d:.1}s")),
                            Err(e) => status_msg.set(format!("{e}")),
                        },
                        "Stop ({ui.rec_sec:.1}s)"
                    }
                    button {
                        onclick: move |_| {
                            ctrl.write().cancel_recording();
                            status_msg.set("Recording cancelled".into());
                        },
                        "Cancel"
                    }
                    div { class: "rms-meter", aria_label: "Input Level",
                        div { class: "rms-fill", style: format!("width: {rms_pct:.0}%;") }
                    }
                }
                select {
                    aria_label: "Microphone Input Device",
                    value: "{selected_dev}",
                    onchange: move |ev| {
                        let val = ev.value();
                        ctrl.write().selected_input_device = if val.is_empty() { None } else { Some(val) };
                    },
                    option { value: "", "Default Microphone" }
                    for dev in ui.input_devices.iter() {
                        option { value: "{dev.name}", selected: dev.name == selected_dev, "{dev.name}" }
                    }
                }
                button {
                    class: if ui.preroll_enabled { "primary" } else { "" },
                    onclick: move |_| {
                        let mut c = ctrl.write();
                        c.preroll_enabled = !c.preroll_enabled;
                    },
                    if ui.preroll_enabled { "Pre-roll Click: ON" } else { "Pre-roll Click: OFF" }
                }
                button {
                    onclick: move |_| {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("Audio", &["wav", "mp3", "m4a"])
                            .pick_file()
                        {
                            match ctrl.write().load_file_for_trim(&path) {
                                Ok(d) => status_msg.set(format!("Loaded {} ({d:.1}s)", path.display())),
                                Err(e) => status_msg.set(format!("{e}")),
                            }
                        }
                    },
                    "{cat.import_audio}"
                }
                button {
                    onclick: move |_| match ctrl.write().load_builtin_demo() {
                        Ok(_) => status_msg.set("Loaded built-in demo".into()),
                        Err(error) => status_msg.set(format!("{error}")),
                    },
                    "Demo: {cat.demo_title}"
                }
            }

            div { class: "wave-strip",
                for (lo, hi) in ui.waveform_peaks.iter().take(90) {
                    div {
                        class: "wave-bar",
                        style: format!("height: {:.0}%;", ((hi - lo).clamp(0.05, 2.0) * 45.0).max(6.0))
                    }
                }
            }
            div { class: "controls",
                span { class: "muted", "Selection: {ui.trim_s:.1}s - {ui.trim_e:.1}s ({ui.trim_e - ui.trim_s:.1}s)" }
                button { onclick: move |_| ctrl.write().nudge_trim_start(-1.0), "Start -1s" }
                button { onclick: move |_| ctrl.write().nudge_trim_start(1.0), "Start +1s" }
                button { onclick: move |_| ctrl.write().nudge_trim_end(-1.0), "End -1s" }
                button { onclick: move |_| ctrl.write().nudge_trim_end(1.0), "End +1s" }
                button {
                    onclick: move |_| {
                        ctrl.write().clamp_selection_to_120s();
                        status_msg.set("Clamped selection to 120s".into());
                    },
                    "Trim <= 120s"
                }
                button {
                    onclick: move |_| {
                        let now = now_millis();
                        if let Some(b) = ctrl.write().tap_tempo(now) {
                            status_msg.set(format!("Tapped tempo: {b} BPM"));
                        } else {
                            status_msg.set("Keep tapping (>= 4 taps)...".into());
                        }
                    },
                    "Tap Tempo ({ui.bpm} BPM)"
                }
                button {
                    onclick: move |_| {
                        let next = if cur_meter == Meter::FourFour { Meter::ThreeFour } else { Meter::FourFour };
                        ctrl.write().selected_meter = next;
                    },
                    "Meter: {cur_meter.beats_per_bar()}/4"
                }
                button {
                    class: "primary",
                    onclick: move |_| {
                        let t = save_title_input.read().clone();
                        match ctrl.write().analyze_loaded_selection(Some(&t)) {
                            Ok(_) => status_msg.set("Score generated".into()),
                            Err(e) => status_msg.set(format!("{e}")),
                        }
                    },
                    "{cat.generate_score}"
                }
            }
        }
    }
}

pub fn render_edit_step(
    mut ctrl: Signal<AppController>,
    mut status_msg: Signal<String>,
    ui: &UiSnapshot,
) -> Element {
    let cat = &ui.cat;
    let prefs_view = ui.prefs_view;
    let show_names = ui.show_names;

    rsx! {
        section { class: "card",
            div { class: "controls",
                button {
                    onclick: move |_| {
                        let next = if prefs_view == ScoreView::PitchRoll { ScoreView::Staff } else { ScoreView::PitchRoll };
                        ctrl.write().switch_view(next);
                    },
                    if prefs_view == ScoreView::PitchRoll { "Staff View" } else { "PitchRoll View" }
                }
                button {
                    onclick: move |_| ctrl.write().toggle_note_names(),
                    if show_names { "Hide A-G" } else { "Show A-G" }
                }
                button {
                    onclick: move |_| {
                        if let Err(e) = ctrl.write().play_audible_preview(AuditionSource::VocalRaw) {
                            status_msg.set(format!("{e}"));
                        }
                    },
                    "Listen Vocal"
                }
                button {
                    onclick: move |_| {
                        if let Err(e) = ctrl.write().play_audible_preview(AuditionSource::PianoGuide) {
                            status_msg.set(format!("{e}"));
                        }
                    },
                    "Listen Piano"
                }
                button {
                    onclick: move |_| {
                        if let Err(e) = ctrl.write().play_ab_compare_for_selected() {
                            status_msg.set(format!("{e}"));
                        } else {
                            status_msg.set("Playing A/B compare (Vocal -> 220ms -> Piano)".into());
                        }
                    },
                    "A/B Compare"
                }
                button { onclick: move |_| ctrl.write().stop_audio(), "Stop" }
                span { class: "kbd-hint",
                    if ui.is_playing { "Playing {ui.playhead_sec:.1}s" } else { "Space: Play/Stop · ←/→: Note · Cmd+Z: Undo" }
                }
            }

            if !ui.doubt_ids.is_empty() {
                div { class: "doubt-bar",
                    span { "Doubts ({ui.doubt_ids.len()}): " }
                    for did in ui.doubt_ids.iter() {
                        {
                            let id_clone = did.clone();
                            rsx! {
                                button {
                                    onclick: move |_| ctrl.write().session.selected_event_id = Some(id_clone.clone()),
                                    "{did}"
                                }
                            }
                        }
                    }
                }
            }

            div { class: "score-canvas", dangerous_inner_html: "{ui.svg_markup}" }

            div { class: "note-chips",
                for n in ui.draft_notes.iter() {
                    {
                        let nid = n.event_id.clone();
                        let nid2 = n.event_id.clone();
                        let is_sel = ui.selected_id.as_deref() == Some(nid.as_str());
                        let is_multi = ui.multi_sel.contains(&nid);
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
                                "{nid} ({n.pitch})"
                            }
                        }
                    }
                }
            }

            div { class: "controls",
                button {
                    onclick: move |_| {
                        if let Some(id) = ctrl.write().select_adjacent_note(-1) {
                            status_msg.set(format!("Selected {id}"));
                        }
                    },
                    "Prev Note"
                }
                button {
                    onclick: move |_| {
                        if let Some(id) = ctrl.write().select_adjacent_note(1) {
                            status_msg.set(format!("Selected {id}"));
                        }
                    },
                    "Next Note"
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
                    "-1 st"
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
                    "+1 st"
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
                    "Shorten"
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
                    "Extend"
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
                    "Split"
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
                    "Batch Merge ({ui.multi_sel.len()})"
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
                    "Keep Vocal"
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
                    "Delete"
                }
                button {
                    onclick: move |_| {
                        if let Err(e) = ctrl.write().apply_edit(EditOp::RebeatCommit {
                            meter: None,
                            key_sig: Some(KeySignature::new(5, KeyMode::Major, -1)),
                            downbeat_offset: None,
                            anchors: vec![],
                            overlap_resolution: OverlapResolution::PauseOnConflict,
                        }) {
                            status_msg.set(format!("{e}"));
                        }
                    },
                    "Key F Maj (Spell Only)"
                }
                button {
                    onclick: move |_| {
                        if let Err(e) = ctrl.write().apply_edit(EditOp::Undo) {
                            status_msg.set(format!("{e}"));
                        }
                    },
                    "Undo"
                }
                button {
                    onclick: move |_| {
                        if let Err(e) = ctrl.write().apply_edit(EditOp::Redo) {
                            status_msg.set(format!("{e}"));
                        }
                    },
                    "Redo"
                }
                button {
                    class: "primary",
                    onclick: move |_| match ctrl.write().lock_and_arrange(Style::PianoBallad, 41) {
                        Ok((m, _)) => status_msg.set(format!("Locked melody v{}", m.version_no())),
                        Err(e) => status_msg.set(format!("{e}")),
                    },
                    "{cat.lock_and_arrange}"
                }
            }
        }
    }
}

pub fn render_arrange_step(
    mut ctrl: Signal<AppController>,
    mut status_msg: Signal<String>,
    ui: &UiSnapshot,
) -> Element {
    let cat = &ui.cat;
    let selected_bar = ui.selected_bar;
    let selected_slot = ui.chords.iter().find(|s| s.bar_index == selected_bar);
    let selected_alt_label = selected_slot
        .and_then(|s| s.alternative)
        .map(|c| c.display_name(false));
    let selected_bar_pinned =
        ui.pinned_bars.contains(&selected_bar) || selected_slot.is_some_and(|s| s.fixed);
    let playback_mode = ui.playback_mode;

    rsx! {
        section { class: "card",
            // Melody version selector & Favorite switcher
            div { class: "controls",
                span { class: "muted", "Melody:" }
                for (mid, ver) in ui.melody_versions.iter() {
                    {
                        let mid_click = mid.clone();
                        let ver_num = *ver;
                        let is_cur = ui.active_melody_id.as_deref() == Some(mid.as_str());
                        rsx! {
                            button {
                                class: if is_cur { "primary" } else { "" },
                                onclick: move |_| match ctrl.write().select_melody_version(&mid_click) {
                                    Ok(_) => status_msg.set(format!("Switched to locked melody v{ver_num}")),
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
                        Ok(a) => status_msg.set(if a.favorited {
                            "Favorited current arrangement".into()
                        } else {
                            "Removed arrangement from favorites".into()
                        }),
                        Err(e) => status_msg.set(format!("{e}")),
                    },
                    if ui.active_favorited { "★ Favorited" } else { "☆ Favorite" }
                }
                for (idx, (aid, st, _seed)) in ui.favorite_arrangements.iter().enumerate() {
                    {
                        let aid_click = aid.clone();
                        let is_cur = ui.active_arrangement_id.as_deref() == Some(aid.as_str());
                        let label = match st {
                            Style::PianoBallad => "Ballad",
                            Style::LightPop => "Pop",
                        };
                        rsx! {
                            button {
                                class: if is_cur { "fav" } else { "" },
                                onclick: move |_| match ctrl.write().select_arrangement(&aid_click) {
                                    Ok(_) => status_msg.set(format!("Switched to Favorite #{}", idx + 1)),
                                    Err(e) => status_msg.set(format!("{e}")),
                                },
                                "★ #{idx + 1} ({label})"
                            }
                        }
                    }
                }
            }

            div { class: "controls",
                button {
                    class: if ui.active_style == Style::PianoBallad { "primary" } else { "" },
                    onclick: move |_| {
                        let mut c = ctrl.write();
                        c.active_style = Style::PianoBallad;
                        if let Ok(snap) = c.current_snapshot() {
                            if let Some(mid) = snap.project.active_melody_id.as_deref() {
                                if let Some(m) = snap.melodies.iter().find(|m| m.melody_id() == mid).cloned() {
                                    let _ = c.run_arrange_for_locked(&snap.project.project_id, snap.project.rev, &m, Style::PianoBallad, 11, vec![], vec![], None);
                                }
                            }
                        }
                    },
                    "{cat.style_piano_ballad}"
                }
                button {
                    class: if ui.active_style == Style::LightPop { "primary" } else { "" },
                    onclick: move |_| {
                        let mut c = ctrl.write();
                        c.active_style = Style::LightPop;
                        if let Ok(snap) = c.current_snapshot() {
                            if let Some(mid) = snap.project.active_melody_id.as_deref() {
                                if let Some(m) = snap.melodies.iter().find(|m| m.melody_id() == mid).cloned() {
                                    let _ = c.run_arrange_for_locked(&snap.project.project_id, snap.project.rev, &m, Style::LightPop, 41, vec![], vec![], None);
                                }
                            }
                        }
                    },
                    "{cat.style_light_pop}"
                }
                button {
                    onclick: move |_| {
                        if let Err(e) = ctrl.write().play_audible_preview(AuditionSource::BackingOnly) {
                            status_msg.set(format!("{e}"));
                        }
                    },
                    "Play Backing Only"
                }
                button {
                    onclick: move |_| {
                        if let Err(e) = ctrl.write().play_audible_preview(AuditionSource::PianoGuide) {
                            status_msg.set(format!("{e}"));
                        }
                    },
                    "Play With Guide"
                }
                button { onclick: move |_| ctrl.write().stop_audio(), "Stop" }
                button {
                    onclick: move |_| {
                        let mut c = ctrl.write();
                        let next = if playback_mode == PlaybackMode::SteadyTempo {
                            let _ = c.build_demo_reliable_beat_map();
                            PlaybackMode::FollowVocal
                        } else {
                            PlaybackMode::SteadyTempo
                        };
                        c.playback_mode = next;
                    },
                    if playback_mode == PlaybackMode::FollowVocal { "{cat.mode_follow_vocal}" } else { "{cat.mode_steady_tempo}" }
                }
                button {
                    onclick: move |_| match ctrl.write().fork_draft_from_active() {
                        Ok(_) => status_msg.set("Forked new editable draft (locked melody preserved)".into()),
                        Err(e) => status_msg.set(format!("{e}")),
                    },
                    "Fork New Draft"
                }
            }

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
                                "Bar {b}: {cname}{alt_suffix} ",
                                if is_pinned { "[PIN]" }
                            }
                        }
                    }
                }
            }

            div { class: "controls",
                button {
                    onclick: move |_| ctrl.write().toggle_pin_bar(selected_bar),
                    "Pin / Unpin Bar {selected_bar}"
                }
                button {
                    disabled: selected_bar_pinned || selected_alt_label.is_none(),
                    onclick: move |_| match ctrl.write().swap_bar_chord(selected_bar) {
                        Ok(_) => status_msg.set(format!("Swapped Bar {selected_bar} to alternative chord (exterior frozen)")),
                        Err(e) => status_msg.set(format!("{e}")),
                    },
                    if let Some(ref alt) = selected_alt_label {
                        "Try Alt Chord: {alt}"
                    } else {
                        "No Alt Chord"
                    }
                }
                button {
                    onclick: move |_| {
                        let seed = now_millis();
                        match ctrl.write().rearrange_single_bar(selected_bar, seed) {
                            Ok(_) => status_msg.set(format!("Re-arranged Bar {selected_bar} only (exterior frozen)")),
                            Err(e) => status_msg.set(format!("{e}")),
                        }
                    },
                    "Re-arrange Bar {selected_bar} Only"
                }
                button {
                    class: "primary",
                    onclick: move |_| ctrl.write().step = StepPage::Export,
                    "Proceed to {cat.step_export}"
                }
            }

            // Per-track Backing Mixer (I-05: MelodyGuide never appears here)
            div { class: "mixer-panel",
                strong { "Backing Track Mixer" }
                if !ui.has_active_backing {
                    div { class: "warn-bar", "All backing tracks are muted (AUDIO_ALL_MUTED): pure-backing WAV export is disabled; MIDI export remains available." }
                }
                for track in ui.active_tracks.iter().filter(|t| t.role.is_backing()) {
                    {
                        let role = track.role;
                        let muted = track.muted;
                        let gain = track.gain_db;
                        rsx! {
                            div { class: "mixer-row",
                                span { strong { "{track.name}" } span { class: "muted", " · {gain:+.1} dB" } }
                                div { class: "controls",
                                    button {
                                        class: if muted { "danger" } else { "" },
                                        onclick: move |_| {
                                            if let Err(e) = ctrl.write().toggle_backing_track_mute(role) {
                                                status_msg.set(format!("{e}"));
                                            }
                                        },
                                        if muted { "Unmute" } else { "Mute" }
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

            div { class: "score-canvas", dangerous_inner_html: "{ui.svg_markup}" }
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

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
