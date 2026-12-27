#![forbid(unsafe_code)]

//! Humfolio Dioxus Desktop `0.7.10` full 4-step offline application (`WP-08 / 09 / 10 / I-09`).
//!
//! Enforces strict local-only WebView navigation (`is_allowed_local_webview_url`),
//! 7-language unified brand (`Humfolio`), CPAL audio playback/recording, and native file dialogs.

use std::time::{SystemTime, UNIX_EPOCH};

use dioxus::desktop::{Config, WindowBuilder};
use dioxus::prelude::*;
use humfolio_audio::AuditionSource;
use humfolio_core::{
    EditOp, ExportFormat, KeyMode, KeySignature, Locale, Meter, OverlapResolution, PlaybackMode,
    ScoreView, Style, BRAND_NAME,
};
use humfolio_desktop::{is_allowed_local_webview_url, AppController, StepPage};
use humfolio_project::DataDir;
use uuid::Uuid;

fn main() {
    let cfg = Config::new()
        .with_window(
            WindowBuilder::new()
                .with_title(BRAND_NAME)
                .with_resizable(true),
        )
        .with_navigation_handler(is_allowed_local_webview_url);

    dioxus::LaunchBuilder::desktop().with_cfg(cfg).launch(App);
}

#[component]
fn App() -> Element {
    let mut ctrl = use_signal(|| {
        let dd = DataDir::default_os().expect("Humfolio OS data directory available");
        let mut c = AppController::open(dd, vec!["zh-Hans".into(), "en".into()])
            .expect("initialize Humfolio controller");
        let _ = c.load_builtin_demo();
        c
    });
    let mut status_msg = use_signal(String::new);
    let mut show_library = use_signal(|| false);
    let mut show_diag = use_signal(|| false);
    let mut save_title_input = use_signal(|| "My Humfolio Song".to_string());

    let (
        cat,
        active_locale,
        prefs_view,
        show_names,
        step,
        rev,
        title,
        saved,
        svg_markup,
        selected_id,
        is_recording,
        rec_sec,
        bpm,
        meter,
        trim_s,
        trim_e,
        waveform_peaks,
        draft_notes,
        doubt_ids,
        multi_sel,
        chords,
        pinned_bars,
        selected_bar,
        active_style,
        playback_mode,
        has_locked,
        saved_projects,
        diag_json,
    ) = {
        let c = ctrl.read();
        let snap = c.current_snapshot().ok();
        let rev = snap.as_ref().map(|s| s.project.rev).unwrap_or(0);
        let title = snap
            .as_ref()
            .map(|s| s.project.title.clone())
            .unwrap_or_else(|| c.catalog().demo_title.to_string());
        let saved = snap.as_ref().is_some_and(|s| s.project.saved);
        let draft_notes = snap
            .as_ref()
            .and_then(|s| {
                s.project
                    .active_draft_id
                    .as_deref()
                    .and_then(|did| s.drafts.iter().find(|d| d.draft_id == did))
            })
            .map(|d| d.notes.clone())
            .unwrap_or_default();
        let doubt_ids: Vec<String> = draft_notes
            .iter()
            .filter(|n| !n.doubt_reasons.is_empty() && !n.confirmed_doubt)
            .map(|n| n.event_id.clone())
            .collect();
        let chords = snap
            .as_ref()
            .and_then(|s| {
                s.project
                    .active_arrangement_id
                    .as_deref()
                    .and_then(|aid| s.arrangements.iter().find(|a| a.arrangement_id == aid))
            })
            .map(|a| a.chords.clone())
            .unwrap_or_default();
        let has_locked = snap
            .as_ref()
            .is_some_and(|s| s.project.active_melody_id.is_some());
        let peaks = c
            .active_waveform
            .as_ref()
            .map(|w| w.peaks.clone())
            .unwrap_or_default();
        let diag = serde_json::to_string_pretty(&c.diagnostic_summary()).unwrap_or_default();
        (
            c.catalog(),
            c.active_locale(),
            c.prefs().view,
            c.prefs().show_note_names,
            c.step,
            rev,
            title,
            saved,
            c.render_current_score_svg((0, 15_360)),
            c.session.selected_event_id.clone(),
            c.is_recording(),
            c.recording_elapsed_sec(),
            c.selected_bpm,
            c.selected_meter,
            c.trim_start_sec,
            c.trim_end_sec,
            peaks,
            draft_notes,
            doubt_ids,
            c.multi_selected_ids.clone(),
            chords,
            c.pinned_bars.clone(),
            c.selected_bar,
            c.active_style,
            c.playback_mode,
            has_locked,
            c.list_saved_projects(),
            diag,
        )
    };

    rsx! {
        style { {APP_CSS} }
        div {
            class: "shell",
            tabindex: "0",
            onkeydown: move |ev| {
                if ev.key() == Key::Escape {
                    show_library.set(false);
                    show_diag.set(false);
                }
            },
            header { class: "topbar",
                div { class: "brand", "{BRAND_NAME}" }
                nav { class: "steps",
                    button {
                        class: if step == StepPage::Record { "step active" } else { "step" },
                        onclick: move |_| ctrl.write().step = StepPage::Record,
                        "1. {cat.step_record}"
                    }
                    button {
                        class: if step == StepPage::Edit { "step active" } else { "step" },
                        onclick: move |_| ctrl.write().step = StepPage::Edit,
                        "2. {cat.step_edit}"
                    }
                    button {
                        class: if step == StepPage::Arrange { "step active" } else { "step" },
                        disabled: !has_locked,
                        onclick: move |_| ctrl.write().step = StepPage::Arrange,
                        "3. {cat.step_arrange}"
                    }
                    button {
                        class: if step == StepPage::Export { "step active" } else { "step" },
                        disabled: !has_locked,
                        onclick: move |_| ctrl.write().step = StepPage::Export,
                        "4. {cat.step_export}"
                    }
                }
                div { class: "toolbar-right",
                    span { class: "badge", if saved { "{cat.state_saved}" } else { "{cat.state_unsaved}" } }
                    button { onclick: move |_| show_library.set(true), "Library" }
                    button { onclick: move |_| show_diag.set(true), "Diag" }
                    select {
                        aria_label: "Language",
                        value: "{active_locale.code()}",
                        onchange: move |ev| {
                            if let Some(loc) = Locale::from_tag(&ev.value()) {
                                ctrl.write().switch_language(loc);
                            }
                        },
                        for loc in Locale::ALL {
                            option { value: "{loc.code()}", selected: loc == active_locale, "{loc.autonym()}" }
                        }
                    }
                }
            }

            main { class: "content",
                div { class: "row-between meta-bar",
                    div {
                        strong { "{title}" }
                        span { class: "muted", " · rev {rev} · {bpm} BPM · {meter.beats_per_bar()}/{meter.beat_unit()}" }
                    }
                    span { class: "muted", "{cat.local_privacy_notice}" }
                }
                if !status_msg.read().is_empty() {
                    div { class: "status", "{status_msg}" }
                }

                // === STEP 1: RECORD / IMPORT ===
                if step == StepPage::Record {
                    section { class: "card",
                        h2 { "{cat.step_record}" }
                        div { class: "controls",
                            if !is_recording {
                                button {
                                    class: "primary",
                                    onclick: move |_| {
                                        let res = ctrl.write().start_recording();
                                        match res {
                                            Ok(()) => status_msg.set("Recording... (>= 5s)".into()),
                                            Err(e) => status_msg.set(format!("{e}")),
                                        }
                                    },
                                    "{cat.start_recording}"
                                }
                            } else {
                                button {
                                    class: "danger",
                                    onclick: move |_| {
                                        let res = ctrl.write().stop_recording();
                                        match res {
                                            Ok(d) => status_msg.set(format!("Captured {d:.1}s")),
                                            Err(e) => status_msg.set(format!("{e}")),
                                        }
                                    },
                                    "Stop ({rec_sec:.1}s)"
                                }
                                button {
                                    onclick: move |_| {
                                        ctrl.write().cancel_recording();
                                        status_msg.set("Recording cancelled".into());
                                    },
                                    "Cancel"
                                }
                            }
                            button {
                                onclick: move |_| {
                                    if let Some(path) = rfd::FileDialog::new()
                                        .add_filter("Audio", &["wav", "mp3", "m4a"])
                                        .pick_file()
                                    {
                                        let res = ctrl.write().load_file_for_trim(&path);
                                        match res {
                                            Ok(d) => status_msg.set(format!("Loaded {} ({d:.1}s)", path.display())),
                                            Err(e) => status_msg.set(format!("{e}")),
                                        }
                                    }
                                },
                                "{cat.import_audio}"
                            }
                            button {
                                onclick: move |_| {
                                    let _ = ctrl.write().load_builtin_demo();
                                    status_msg.set("Loaded built-in demo".into());
                                },
                                "Demo: {cat.demo_title}"
                            }
                        }

                        // Waveform summary & trim controls
                        div { class: "wave-strip",
                            for (lo, hi) in waveform_peaks.iter().take(90) {
                                div {
                                    class: "wave-bar",
                                    style: format!("height: {:.0}%;", ((hi - lo).clamp(0.05, 2.0) * 45.0).max(6.0))
                                }
                            }
                        }
                        div { class: "controls",
                            span { class: "muted", "Selection: {trim_s:.1}s - {trim_e:.1}s ({trim_e - trim_s:.1}s)" }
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
                                "Tap Tempo ({bpm} BPM)"
                            }
                            button {
                                onclick: move |_| {
                                    let next = if meter == Meter::FourFour { Meter::ThreeFour } else { Meter::FourFour };
                                    ctrl.write().selected_meter = next;
                                },
                                "Meter: {meter.beats_per_bar()}/4"
                            }
                            button {
                                class: "primary",
                                onclick: move |_| {
                                    let t = save_title_input.read().clone();
                                    let res = ctrl.write().analyze_loaded_selection(Some(&t));
                                    match res {
                                        Ok(_) => status_msg.set("Score generated".into()),
                                        Err(e) => status_msg.set(format!("{e}")),
                                    }
                                },
                                "{cat.generate_score}"
                            }
                        }
                    }
                }

                // === STEP 2: REVIEW & EDIT ===
                if step == StepPage::Edit {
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
                        }

                        if !doubt_ids.is_empty() {
                            div { class: "doubt-bar",
                                span { "Doubts ({doubt_ids.len()}): " }
                                for did in doubt_ids.iter() {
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

                        div { class: "score-canvas", dangerous_inner_html: "{svg_markup}" }

                        // Interactive note selector + full EditOp bar
                        div { class: "note-chips",
                            for n in draft_notes.iter() {
                                {
                                    let nid = n.event_id.clone();
                                    let nid2 = n.event_id.clone();
                                    let is_sel = selected_id.as_deref() == Some(nid.as_str());
                                    let is_multi = multi_sel.contains(&nid);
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
                                    let eid = ctrl.read().session.selected_event_id.clone();
                                    if let Some(eid) = eid {
                                        let r = ctrl.write().apply_edit(EditOp::ShiftPitch { event_id: eid, semitones: -1 });
                                        if let Err(e) = r { status_msg.set(format!("{e}")); }
                                    }
                                },
                                "-1 st"
                            }
                            button {
                                onclick: move |_| {
                                    let eid = ctrl.read().session.selected_event_id.clone();
                                    if let Some(eid) = eid {
                                        let r = ctrl.write().apply_edit(EditOp::ShiftPitch { event_id: eid, semitones: 1 });
                                        if let Err(e) = r { status_msg.set(format!("{e}")); }
                                    }
                                },
                                "+1 st"
                            }
                            button {
                                onclick: move |_| {
                                    let eid = ctrl.read().session.selected_event_id.clone();
                                    if let Some(eid) = eid {
                                        let r = ctrl.write().apply_edit(EditOp::ResizeDuration { event_id: eid, delta_ticks: -240 });
                                        if let Err(e) = r { status_msg.set(format!("{e}")); }
                                    }
                                },
                                "Shorten"
                            }
                            button {
                                onclick: move |_| {
                                    let eid = ctrl.read().session.selected_event_id.clone();
                                    if let Some(eid) = eid {
                                        let r = ctrl.write().apply_edit(EditOp::ResizeDuration { event_id: eid, delta_ticks: 240 });
                                        if let Err(e) = r { status_msg.set(format!("{e}")); }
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
                                            let r = ctrl.write().apply_edit(EditOp::SplitNote {
                                                event_id: eid,
                                                split_tick: st,
                                                new_event_id: format!("sp_{}", &Uuid::new_v4().simple().to_string()[..6]),
                                            });
                                            if let Err(e) = r { status_msg.set(format!("{e}")); }
                                        }
                                    }
                                },
                                "Split"
                            }
                            button {
                                disabled: multi_sel.len() < 2,
                                onclick: move |_| {
                                    let ids: Vec<String> = ctrl.read().multi_selected_ids.iter().cloned().collect();
                                    let r = ctrl.write().apply_edit(EditOp::BatchMergeNotes { event_ids: ids });
                                    match r {
                                        Ok(_) => ctrl.write().multi_selected_ids.clear(),
                                        Err(e) => status_msg.set(format!("{e}")),
                                    }
                                },
                                "Batch Merge ({multi_sel.len()})"
                            }
                            button {
                                onclick: move |_| {
                                    let eid = ctrl.read().session.selected_event_id.clone();
                                    if let Some(eid) = eid {
                                        let r = ctrl.write().apply_edit(EditOp::ConfirmDoubt { event_id: eid });
                                        if let Err(e) = r { status_msg.set(format!("{e}")); }
                                    }
                                },
                                "Keep Vocal"
                            }
                            button {
                                onclick: move |_| {
                                    let eid = ctrl.read().session.selected_event_id.clone();
                                    if let Some(eid) = eid {
                                        let r = ctrl.write().apply_edit(EditOp::DeleteNote { event_id: eid });
                                        if let Err(e) = r { status_msg.set(format!("{e}")); }
                                    }
                                },
                                "Delete"
                            }
                            button {
                                onclick: move |_| {
                                    let r = ctrl.write().apply_edit(EditOp::RebeatCommit {
                                        meter: None,
                                        key_sig: Some(KeySignature::new(5, KeyMode::Major, -1)),
                                        downbeat_offset: None,
                                        anchors: vec![],
                                        overlap_resolution: OverlapResolution::PauseOnConflict,
                                    });
                                    if let Err(e) = r { status_msg.set(format!("{e}")); }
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
                                onclick: move |_| {
                                    let res = ctrl.write().lock_and_arrange(Style::PianoBallad, 41);
                                    match res {
                                        Ok((m, _)) => status_msg.set(format!("Locked melody v{}", m.version_no())),
                                        Err(e) => status_msg.set(format!("{e}")),
                                    }
                                },
                                "{cat.lock_and_arrange}"
                            }
                        }
                    }
                }

                // === STEP 3: ARRANGE ===
                if step == StepPage::Arrange {
                    section { class: "card",
                        div { class: "controls",
                            button {
                                class: if active_style == Style::PianoBallad { "primary" } else { "" },
                                onclick: move |_| {
                                    let mut c = ctrl.write();
                                    c.active_style = Style::PianoBallad;
                                    if let Ok(snap) = c.current_snapshot() {
                                        if let Some(m) = snap.melodies.last().cloned() {
                                            let _ = c.run_arrange_for_locked(&snap.project.project_id, snap.project.rev, &m, Style::PianoBallad, 11, vec![], vec![], None);
                                        }
                                    }
                                },
                                "{cat.style_piano_ballad}"
                            }
                            button {
                                class: if active_style == Style::LightPop { "primary" } else { "" },
                                onclick: move |_| {
                                    let mut c = ctrl.write();
                                    c.active_style = Style::LightPop;
                                    if let Ok(snap) = c.current_snapshot() {
                                        if let Some(m) = snap.melodies.last().cloned() {
                                            let _ = c.run_arrange_for_locked(&snap.project.project_id, snap.project.rev, &m, Style::LightPop, 41, vec![], vec![], None);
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
                                onclick: move |_| {
                                    if let Err(e) = ctrl.write().fork_draft_from_active() {
                                        status_msg.set(format!("{e}"));
                                    } else {
                                        status_msg.set("Forked new editable draft (locked melody preserved)".into());
                                    }
                                },
                                "Fork New Draft"
                            }
                        }

                        div { class: "chord-grid",
                            for slot in chords.iter() {
                                {
                                    let b = slot.bar_index;
                                    let is_pinned = pinned_bars.contains(&b) || slot.fixed;
                                    let is_sel = selected_bar == b;
                                    let cname = slot.chord.display_name(false);
                                    rsx! {
                                        button {
                                            class: if is_sel { "chord-cell active" } else { "chord-cell" },
                                            onclick: move |_| ctrl.write().selected_bar = b,
                                            "Bar {b}: {cname} ",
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

                        div { class: "score-canvas", dangerous_inner_html: "{svg_markup}" }
                    }
                }

                // === STEP 4: EXPORT ===
                if step == StepPage::Export {
                    section { class: "card",
                        h2 { "{cat.step_export}" }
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
                                onclick: move |_| export_with_dialog(&mut ctrl, &mut status_msg, ExportFormat::WavBacking, "humfolio-backing.wav", "wav"),
                                "{cat.export_pure_backing} (48kHz/24-bit)"
                            }
                            button {
                                onclick: move |_| export_with_dialog(&mut ctrl, &mut status_msg, ExportFormat::WavMix, "humfolio-mix.wav", "wav"),
                                "{cat.export_vocal_mix}"
                            }
                        }
                    }
                }

                // === LIBRARY MODAL ===
                if *show_library.read() {
                    div { class: "modal-backdrop",
                        div { class: "modal",
                            h3 { "Project Library" }
                            div { class: "controls",
                                input {
                                    value: "{save_title_input}",
                                    maxlength: "48",
                                    oninput: move |e| save_title_input.set(e.value()),
                                }
                                button {
                                    class: "primary",
                                    onclick: move |_| {
                                        let t = save_title_input.read().clone();
                                        let mut c = ctrl.write();
                                        if let Some(pid) = c.active_project_id.clone() {
                                            match c.service_mut().save_project(&pid, &t) {
                                                Ok(r) => status_msg.set(format!("Saved '{t}' (rev {r})")),
                                                Err(e) => status_msg.set(format!("{e}")),
                                            }
                                        }
                                    },
                                    "Save Current"
                                }
                            }
                            p { class: "muted", "{cat.delete_confirm_note}" }
                            for p in saved_projects.iter() {
                                {
                                    let pid_open = p.project_id.clone();
                                    let pid_del = p.project_id.clone();
                                    rsx! {
                                        div { class: "row-between lib-row",
                                            span { "{p.title} (rev {p.rev})" }
                                            div { class: "controls",
                                                button {
                                                    onclick: move |_| {
                                                        if ctrl.write().open_saved_project(&pid_open).is_ok() {
                                                            show_library.set(false);
                                                        }
                                                    },
                                                    "Open"
                                                }
                                                button {
                                                    class: "danger",
                                                    onclick: move |_| {
                                                        let _ = ctrl.write().service_mut().delete_project(&format!("del_{}", Uuid::new_v4().simple()), &pid_del, true);
                                                    },
                                                    "Delete"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            button { onclick: move |_| show_library.set(false), "Close" }
                        }
                    }
                }

                // === DIAGNOSTIC SUMMARY MODAL (R12 / I-09) ===
                if *show_diag.read() {
                    div { class: "modal-backdrop",
                        div { class: "modal",
                            h3 { "Diagnostic Summary (Privacy Preview)" }
                            pre { class: "diag-pre", "{diag_json}" }
                            button { onclick: move |_| show_diag.set(false), "Close" }
                        }
                    }
                }
            }
        }
    }
}

fn export_with_dialog(
    ctrl: &mut Signal<AppController>,
    status_msg: &mut Signal<String>,
    fmt: ExportFormat,
    default_name: &str,
    ext: &str,
) {
    if let Some(raw_path) = rfd::FileDialog::new()
        .set_file_name(default_name)
        .add_filter(ext, &[ext])
        .save_file()
    {
        let safe_path = AppController::collision_safe_path(&raw_path);
        let mut c = ctrl.write();
        let bm = c
            .current_snapshot()
            .ok()
            .and_then(|s| s.beat_maps.last().cloned());
        match c.export_artifact(fmt, &safe_path, bm.as_ref()) {
            Ok(p) => status_msg.set(format!("Exported -> {}", p.display())),
            Err(e) => status_msg.set(format!("{e}")),
        }
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

const APP_CSS: &str = r#"
* { box-sizing: border-box; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; }
body { margin: 0; background: #f4f6f9; color: #18222f; }
.shell { min-height: 100vh; display: flex; flex-direction: column; outline: none; }
.topbar { min-height: 64px; padding: 10px 20px; background: #fff; border-bottom: 1px solid #e2e8f0; display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 10px; }
.brand { font-size: 20px; font-weight: 800; color: #183b53; letter-spacing: -0.4px; }
.steps { display: flex; flex-wrap: wrap; gap: 6px; }
.step { border: 1px solid #cbd5e1; background: #fff; padding: 6px 12px; border-radius: 999px; cursor: pointer; font-weight: 600; font-size: 13px; }
.step.active { background: #183b53; color: #fff; border-color: #183b53; }
.toolbar-right { display: flex; align-items: center; gap: 8px; }
.badge { font-size: 12px; padding: 3px 10px; border-radius: 999px; background: #d5eee8; color: #123f38; font-weight: 600; }
.content { padding: 18px 22px; max-width: 1180px; width: 100%; margin: 0 auto; }
.meta-bar { margin-bottom: 10px; }
.card { background: #fff; border: 1px solid #e2e8f0; border-radius: 14px; padding: 18px; }
.row-between { display: flex; justify-content: space-between; align-items: center; flex-wrap: wrap; gap: 8px; }
.muted { color: #64748b; font-size: 13px; }
.status { background: #eef6ff; color: #1e3a8a; padding: 8px 12px; border-radius: 8px; font-size: 13px; margin-bottom: 12px; }
.controls { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin: 12px 0; }
button, select, input { padding: 7px 12px; border-radius: 8px; border: 1px solid #cbd5e1; background: #fff; font-weight: 600; font-size: 13px; }
button { cursor: pointer; }
button:disabled { opacity: 0.45; cursor: not-allowed; }
button.primary { background: #247265; color: #fff; border-color: #247265; }
button.danger { background: #b91c1c; color: #fff; border-color: #b91c1c; }
.score-canvas { overflow-x: auto; border: 1px solid #e2e8f0; border-radius: 10px; padding: 10px; background: #f8fafc; margin: 10px 0; }
.wave-strip { display: flex; align-items: center; gap: 2px; height: 64px; background: #f1f5f9; border-radius: 8px; padding: 6px; overflow: hidden; }
.wave-bar { flex: 1; background: #247265; border-radius: 2px; min-width: 2px; }
.doubt-bar { background: #fffbeb; border: 1px solid #fcd34d; padding: 8px 10px; border-radius: 8px; display: flex; flex-wrap: wrap; gap: 6px; align-items: center; margin-bottom: 8px; }
.note-chips, .chord-grid { display: flex; flex-wrap: wrap; gap: 6px; margin: 10px 0; }
.chip, .chord-cell { font-size: 12px; padding: 5px 9px; }
.chip.active, .chord-cell.active { background: #6d28d9; color: #fff; border-color: #6d28d9; }
.chip.multi { background: #dbeafe; border-color: #3b82f6; }
.modal-backdrop { position: fixed; inset: 0; background: rgba(15,23,42,0.45); display: flex; align-items: center; justify-content: center; padding: 16px; }
.modal { background: #fff; border-radius: 14px; padding: 20px; max-width: 560px; width: 100%; max-height: 80vh; overflow-y: auto; }
.lib-row { padding: 8px 0; border-bottom: 1px solid #e2e8f0; }
.diag-pre { background: #0f172a; color: #e2e8f0; padding: 12px; border-radius: 8px; font-size: 12px; overflow-x: auto; }
"#;
