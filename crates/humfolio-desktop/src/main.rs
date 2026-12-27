#![forbid(unsafe_code)]

//! Humfolio Dioxus Desktop `0.7.10` full 4-step offline application (`WP-08 / 09 / 10 / I-09`).
//!
//! Enforces strict local-only WebView navigation (`is_allowed_local_webview_url`),
//! 7-language unified brand (`Humfolio`), CPAL audio playback/recording, keyboard shortcuts,
//! and native file dialogs.

mod modals;
mod styles;
mod views;

use dioxus::desktop::{Config, WindowBuilder};
use dioxus::prelude::*;
use humfolio_core::{EditOp, Locale, BRAND_NAME};
use humfolio_desktop::{is_allowed_local_webview_url, AppController, StepPage};
use humfolio_project::DataDir;

use modals::render_modals;
use styles::APP_CSS;
use views::{
    render_arrange_step, render_edit_step, render_export_step, render_record_step, UiSnapshot,
};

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

fn fail_startup(message: &str) -> ! {
    eprintln!("{message}");
    rfd::MessageDialog::new()
        .set_title("Humfolio could not start")
        .set_description(message)
        .show();
    std::process::exit(1)
}

#[component]
fn App() -> Element {
    let mut ctrl = use_signal(|| {
        let dd = DataDir::default_os().unwrap_or_else(|error| {
            fail_startup(&format!(
                "Cannot resolve the Humfolio data directory: {error}"
            ))
        });
        let mut c = AppController::open(dd, vec!["zh-Hans".into(), "en".into()])
            .unwrap_or_else(|error| fail_startup(&format!("Cannot initialize Humfolio: {error}")));
        if let Err(error) = c.load_builtin_demo() {
            eprintln!("Humfolio could not load the built-in demo: {error}");
        }
        c
    });
    let mut status_msg = use_signal(String::new);
    let mut show_library = use_signal(|| false);
    let mut show_diag = use_signal(|| false);
    let save_title_input = use_signal(|| "My Humfolio Song".to_string());

    let (active_locale, step, rev, title, saved, has_locked, ui) = {
        let c = ctrl.read();
        let snap = c.current_snapshot().ok();
        let rev = snap.as_ref().map_or(0, |s| s.project.rev);
        let title = snap.as_ref().map_or_else(
            || c.catalog().demo_title.to_string(),
            |s| s.project.title.clone(),
        );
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
        let active_arr = snap.as_ref().and_then(|s| {
            s.project
                .active_arrangement_id
                .as_deref()
                .and_then(|aid| s.arrangements.iter().find(|a| a.arrangement_id == aid))
        });
        let chords = active_arr.map(|a| a.chords.clone()).unwrap_or_default();
        let active_tracks = active_arr.map(|a| a.tracks.clone()).unwrap_or_default();
        let has_active_backing =
            active_arr.is_some_and(humfolio_core::Arrangement::has_active_backing_track);
        let active_favorited = active_arr.is_some_and(|a| a.favorited);
        let favorite_arrangements = snap
            .as_ref()
            .map(|s| {
                s.arrangements
                    .iter()
                    .filter(|a| a.favorited)
                    .map(|a| (a.arrangement_id.clone(), a.style, a.seed))
                    .collect()
            })
            .unwrap_or_default();
        let melody_versions = snap
            .as_ref()
            .map(|s| {
                s.melodies
                    .iter()
                    .map(|m| (m.melody_id().to_string(), m.version_no()))
                    .collect()
            })
            .unwrap_or_default();
        let active_melody_id = snap
            .as_ref()
            .and_then(|s| s.project.active_melody_id.clone());
        let active_arrangement_id = snap
            .as_ref()
            .and_then(|s| s.project.active_arrangement_id.clone());
        let has_locked = active_melody_id.is_some();
        let has_reliable_beat_map = snap.as_ref().is_some_and(|s| {
            active_melody_id
                .as_deref()
                .is_some_and(|mid| s.beat_maps.iter().any(|b| b.is_reliable_for(mid)))
        });
        let peaks = c
            .active_waveform
            .as_ref()
            .map(|w| w.peaks.clone())
            .unwrap_or_default();
        let diag_json = serde_json::to_string_pretty(&c.diagnostic_summary()).unwrap_or_default();

        let ui = UiSnapshot {
            cat: c.catalog(),
            prefs_view: c.prefs().view,
            show_names: c.prefs().show_note_names,
            svg_markup: c.render_current_score_svg((0, 15_360)),
            selected_id: c.session.selected_event_id.clone(),
            is_recording: c.is_recording(),
            is_playing: c.is_playing_audio(),
            playhead_sec: c.playhead_sec(),
            rec_sec: c.recording_elapsed_sec(),
            rec_rms: c.recording_level_rms(),
            preroll_enabled: c.preroll_enabled,
            selected_input_device: c.selected_input_device.clone(),
            input_devices: c.list_input_devices(),
            bpm: c.selected_bpm,
            meter: c.selected_meter,
            trim_s: c.trim_start_sec,
            trim_e: c.trim_end_sec,
            waveform_peaks: peaks,
            draft_notes,
            doubt_ids,
            multi_sel: c.multi_selected_ids.clone(),
            chords,
            active_tracks,
            has_active_backing,
            active_favorited,
            favorite_arrangements,
            melody_versions,
            active_melody_id,
            active_arrangement_id,
            pinned_bars: c.pinned_bars.clone(),
            selected_bar: c.selected_bar,
            active_style: c.active_style,
            playback_mode: c.playback_mode,
            has_reliable_beat_map,
            saved_projects: c.list_saved_projects(),
            diag_json,
        };
        (c.active_locale(), c.step, rev, title, saved, has_locked, ui)
    };

    rsx! {
        style { {APP_CSS} }
        div {
            class: "shell",
            tabindex: "0",
            onkeydown: move |ev| {
                if *show_library.read() || *show_diag.read() {
                    if ev.key() == Key::Escape {
                        show_library.set(false);
                        show_diag.set(false);
                    }
                    return;
                }
                let mods = ev.modifiers();
                match ev.key() {
                    Key::Escape => {
                        ctrl.write().stop_audio();
                    }
                    Key::Character(ref ch) if ch == " " => {
                        if let Err(e) = ctrl.write().toggle_play_pause() {
                            status_msg.set(format!("{e}"));
                        }
                    }
                    Key::Character(ref ch)
                        if (ch == "z" || ch == "Z") && (mods.meta() || mods.ctrl()) =>
                    {
                        let op = if mods.shift() { EditOp::Redo } else { EditOp::Undo };
                        if let Err(e) = ctrl.write().apply_edit(op) {
                            status_msg.set(format!("{e}"));
                        }
                    }
                    Key::ArrowLeft if step == StepPage::Edit => {
                        if let Some(id) = ctrl.write().select_adjacent_note(-1) {
                            status_msg.set(format!("Selected {id}"));
                        }
                    }
                    Key::ArrowRight if step == StepPage::Edit => {
                        if let Some(id) = ctrl.write().select_adjacent_note(1) {
                            status_msg.set(format!("Selected {id}"));
                        }
                    }
                    _ => {}
                }
            },
            header { class: "topbar",
                div { class: "brand", "{BRAND_NAME}" }
                nav { class: "steps", aria_label: "Workflow Steps",
                    button {
                        class: if step == StepPage::Record { "step active" } else { "step" },
                        aria_current: if step == StepPage::Record { "step" } else { "false" },
                        onclick: move |_| ctrl.write().step = StepPage::Record,
                        "1. {ui.cat.step_record}"
                    }
                    button {
                        class: if step == StepPage::Edit { "step active" } else { "step" },
                        aria_current: if step == StepPage::Edit { "step" } else { "false" },
                        onclick: move |_| ctrl.write().step = StepPage::Edit,
                        "2. {ui.cat.step_edit}"
                    }
                    button {
                        class: if step == StepPage::Arrange { "step active" } else { "step" },
                        aria_current: if step == StepPage::Arrange { "step" } else { "false" },
                        disabled: !has_locked,
                        onclick: move |_| ctrl.write().step = StepPage::Arrange,
                        "3. {ui.cat.step_arrange}"
                    }
                    button {
                        class: if step == StepPage::Export { "step active" } else { "step" },
                        aria_current: if step == StepPage::Export { "step" } else { "false" },
                        disabled: !has_locked,
                        onclick: move |_| ctrl.write().step = StepPage::Export,
                        "4. {ui.cat.step_export}"
                    }
                }
                div { class: "toolbar-right",
                    span { class: "badge", if saved { "{ui.cat.state_saved}" } else { "{ui.cat.state_unsaved}" } }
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
                        span { class: "muted", " · rev {rev} · {ui.bpm} BPM · {ui.meter.beats_per_bar()}/{ui.meter.beat_unit()}" }
                    }
                    span { class: "muted", "{ui.cat.local_privacy_notice}" }
                }
                if !status_msg.read().is_empty() {
                    div { class: "status", "{status_msg}" }
                }

                if step == StepPage::Record {
                    {render_record_step(ctrl, status_msg, save_title_input, &ui)}
                }
                if step == StepPage::Edit {
                    {render_edit_step(ctrl, status_msg, &ui)}
                }
                if step == StepPage::Arrange {
                    {render_arrange_step(ctrl, status_msg, &ui)}
                }
                if step == StepPage::Export {
                    {render_export_step(ctrl, status_msg, &ui)}
                }

                {render_modals(ctrl, status_msg, show_library, show_diag, save_title_input, &ui)}
            }
        }
    }
}
