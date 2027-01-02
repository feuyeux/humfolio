#![forbid(unsafe_code)]

//! Humfolio Dioxus Desktop `0.7.10` full 4-step offline application (`WP-08 / 09 / 10 / I-09`).
//!
//! Enforces strict local-only WebView navigation (`is_allowed_local_webview_url`),
//! 7-language unified brand (`Humfolio`), CPAL audio playback/recording, keyboard shortcuts,
//! and native file dialogs.

mod arrange_labels;
mod arrange_view;
mod arrange_viz;
mod brand;
mod cursor;
mod modals;
mod platform_io;
mod record_view;
mod styles;
mod views;

#[cfg(not(target_os = "ios"))]
use dioxus::desktop::tao::window::Icon;
#[cfg(not(target_os = "ios"))]
use dioxus::desktop::{icon_from_memory, Config, WindowBuilder};
#[cfg(target_os = "ios")]
use dioxus::mobile::Config;
use dioxus::prelude::*;
use humfolio_core::{EditOp, KeySignature, Locale, Meter, BRAND_NAME};
use humfolio_desktop::{is_allowed_local_webview_url, AppController, StepPage};
use humfolio_project::DataDir;

use arrange_view::render_arrange_step;
use arrange_viz::render_arrangement_timeline_svg;
use brand::topbar_logo_data_uri;
#[cfg(not(target_os = "ios"))]
use brand::APP_ICON_PNG;
use modals::{render_modals, ScoreSettings};
use record_view::render_record_step;
use styles::APP_CSS;
use views::{go, icon, render_edit_step, render_export_step, UiSnapshot};

fn main() {
    #[cfg(not(target_os = "ios"))]
    {
        if std::env::args_os()
            .nth(1)
            .is_some_and(|arg| arg == "--humfolio-infer-worker")
        {
            let code = humfolio_infer::worker_ipc::run_worker();
            std::process::exit(i32::from(code != std::process::ExitCode::SUCCESS));
        }
        let mut cfg = Config::new()
            .with_window(
                WindowBuilder::new()
                    .with_title(BRAND_NAME)
                    .with_inner_size(dioxus::desktop::tao::dpi::LogicalSize::new(1360., 840.))
                    .with_min_inner_size(dioxus::desktop::tao::dpi::LogicalSize::new(960., 680.))
                    .with_resizable(true),
            )
            .with_navigation_handler(is_allowed_local_webview_url);
        #[cfg(target_os = "windows")]
        {
            cfg = cfg.with_menu(None);
        }

        match icon_from_memory::<Icon>(APP_ICON_PNG) {
            Ok(icon) => cfg = cfg.with_icon(icon),
            Err(error) => eprintln!("Humfolio could not decode embedded window icon: {error}"),
        }

        dioxus::LaunchBuilder::desktop().with_cfg(cfg).launch(App);
    }

    #[cfg(target_os = "ios")]
    {
        let cfg = Config::new().with_navigation_handler(is_allowed_local_webview_url);
        dioxus::LaunchBuilder::mobile().with_cfg(cfg).launch(App);
    }
}

fn fail_startup(message: &str) -> ! {
    eprintln!("{message}");
    platform_io::show_startup_error(message);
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
        let c = AppController::open(dd, vec!["zh-Hans".into(), "en".into()])
            .unwrap_or_else(|error| fail_startup(&format!("Cannot initialize Humfolio: {error}")));
        c
    });
    // Some native event loops terminate the process without dropping the root.
    #[cfg(not(target_os = "ios"))]
    {
        let window_id = dioxus::desktop::use_window().window.id();
        dioxus::desktop::use_wry_event_handler(move |event, _| {
            use dioxus::desktop::tao::event::{Event, WindowEvent};
            if matches!(event, Event::LoopDestroyed)
                || matches!(event, Event::WindowEvent { window_id: id, event: WindowEvent::CloseRequested, .. } if *id == window_id)
            {
                if let Err(err) = ctrl.write().cancel_async_job() {
                    eprintln!("Cancel at shutdown: {err}");
                }
                if let Err(err) = ctrl.write().service_mut().close_temp_session() {
                    eprintln!("Temporary session cleanup failed: {err}");
                }
            }
        });
    }
    #[cfg(target_os = "ios")]
    {
        dioxus::mobile::use_wry_event_handler(move |event, _| {
            use dioxus::mobile::tao::event::Event;
            if matches!(event, Event::LoopDestroyed) {
                if let Err(err) = ctrl.write().cancel_async_job() {
                    eprintln!("Cancel at shutdown: {err}");
                }
                if let Err(err) = ctrl.write().service_mut().close_temp_session() {
                    eprintln!("Temporary session cleanup failed: {err}");
                }
            }
        });
    }
    let logo_uri = use_hook(topbar_logo_data_uri);
    let mut status_msg = use_signal(String::new);
    let mut live_tick = use_signal(|| 0u64);
    let mut show_library = use_signal(|| false);
    let mut show_diag = use_signal(|| false);
    let mut pending_score = use_signal(|| None::<ScoreSettings>);
    let mut show_tap_beat = use_signal(|| false);
    let show_staff_in_arrange = use_signal(|| false);
    let mut save_title_input = use_signal(|| "我的哼唱".to_string());

    let mut frame = use_signal(|| (0.0, None::<u64>));
    use_context_provider(|| cursor::FrameClock(frame));
    let layers =
        use_hook(|| std::rc::Rc::new(std::cell::RefCell::new(cursor::StaticLayers::default())));
    let viewport = use_hook(|| std::rc::Rc::new(std::cell::Cell::new((0_u64, 1_u64, 0_u64))));
    let pages = viewport.clone();
    // Only the cursor and elapsed-time components observe the high-frequency
    // signal. The score changes page once per eight bars.
    use_future(move || {
        let pages = std::rc::Rc::clone(&pages);
        async move {
            let mut was_playing = false;
            let mut last_progress = None;
            let mut n = 0u8;
            loop {
                let active = {
                    let c = ctrl.peek();
                    c.has_active_job() || c.is_recording() || c.is_playing_audio()
                };
                tokio::time::sleep(std::time::Duration::from_millis(if active {
                    15
                } else {
                    35
                }))
                .await;
                n = n.wrapping_add(1);
                let (playing, recording, lost, finish_recording, job, done, locale) = {
                    let c = ctrl.peek();
                    (
                        c.is_playing_audio(),
                        c.is_recording(),
                        c.playback_device_lost(),
                        c.recording_elapsed_sec() >= 120. || c.recording_stream_lost(),
                        c.active_job_view(),
                        c.job_finished(),
                        c.active_locale(),
                    )
                };
                if lost {
                    let err = humfolio_core::HumfolioError::new(
                        humfolio_core::ErrorCode::DeviceLost,
                        "Output device disconnected",
                    );
                    ctrl.write().stop_audio();
                    ctrl.write().record_error(&err);
                    views::report::<()>(status_msg, Err(err), locale);
                } else if was_playing && !playing {
                    ctrl.write().stop_audio();
                }
                if recording && finish_recording {
                    views::report(status_msg, ctrl.write().stop_recording_async(), locale);
                }
                if playing {
                    let c = ctrl.peek();
                    let tick = c.playhead_tick();
                    frame.set((c.playhead_sec(), tick));
                    let (a, b, end) = pages.get();
                    if c.step == StepPage::Edit
                        && tick.is_some_and(|t| t < end && (t < a || t >= b))
                    {
                        live_tick += 1;
                    }
                } else if was_playing {
                    frame.set((0., None));
                }
                if (recording || (playing && ctrl.peek().step == StepPage::Record))
                    && n.is_multiple_of(5)
                {
                    live_tick += 1;
                }
                if done {
                    let outcome = ctrl.write().poll_async_job();
                    if let Some(out) = outcome {
                        match out {
                            Ok(path)
                                if job.as_ref().is_some_and(|j| {
                                    j.kind == humfolio_desktop::async_job::JobTaskKind::Export
                                }) =>
                            {
                                status_msg.set(if locale == Locale::Zh {
                                    format!("已导出到 {path}")
                                } else {
                                    format!("Saved to {path}")
                                });
                            }
                            result => views::report(status_msg, result, locale),
                        }
                    }
                } else if job != last_progress {
                    live_tick += 1;
                }
                last_progress = job;
                was_playing = playing;
            }
        }
    });
    let _tick = *live_tick.read();

    let (active_locale, step, title, has_draft, ui) = {
        let c = ctrl.read();
        let snap = c.current_snapshot().ok();
        let mut cache = layers.borrow_mut();
        let revision = snap
            .as_ref()
            .map(|s| format!("{}-{}", s.project.project_id, s.project.rev))
            .unwrap_or_default();
        let title = snap.as_ref().map(|s| s.project.title.clone());
        let has_draft = snap
            .as_ref()
            .is_some_and(|s| s.project.active_draft_id.is_some());
        let draft = snap.as_ref().and_then(|s| {
            s.project
                .active_draft_id
                .as_deref()
                .and_then(|did| s.drafts.iter().find(|d| d.draft_id == did))
        });
        let score_settings = draft.map_or(
            ScoreSettings {
                meter: Meter::FourFour,
                key_sig: KeySignature::C_MAJOR,
                pickup_ticks: 0,
            },
            |d| ScoreSettings {
                meter: d.meter,
                key_sig: d.key_sig,
                pickup_ticks: d.pickup_ticks % d.meter.bar_ticks(),
            },
        );
        let meter = score_settings.meter;
        let draft_notes = draft.map(|d| d.notes.clone()).unwrap_or_default();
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

        let has_reliable_beat_map = snap.as_ref().is_some_and(|s| s.active_beat_map().is_some());
        let peaks = c
            .active_waveform
            .as_ref()
            .map(|w| w.peaks.clone())
            .unwrap_or_default();
        let diag_json = if *show_diag.read() {
            serde_json::to_string_pretty(&c.diagnostic_summary()).unwrap_or_default()
        } else {
            String::new()
        };

        let active_loc = c.active_locale();
        let active_mel = snap.as_ref().and_then(|s| {
            active_melody_id
                .as_deref()
                .and_then(|mid| s.melodies.iter().find(|m| m.melody_id() == mid))
        });
        let timeline_ticks = active_mel
            .zip(active_arr)
            .map_or(1, |(mel, arr)| arrange_viz::timeline_ticks(mel, arr));
        let arrange_timeline_svg = match (active_mel, active_arr) {
            (Some(mel), Some(arr))
                if c.step == StepPage::Arrange && !*show_staff_in_arrange.read() =>
            {
                cache.timeline.get(
                    format!(
                        "{revision}-{:?}-{:?}-{:?}",
                        c.selected_bar, c.pinned_bars, active_loc
                    ),
                    || {
                        render_arrangement_timeline_svg(
                            mel,
                            arr,
                            None,
                            c.selected_bar,
                            &c.pinned_bars,
                            active_loc,
                        )
                    },
                )
            }
            _ => String::new(),
        };
        let arrange_staff_svg = match (snap.as_ref(), active_mel) {
            (Some(s), Some(mel))
                if c.step == StepPage::Arrange && *show_staff_in_arrange.read() =>
            {
                let chord_slice = active_arr.map(|a| a.chords.as_slice());
                cache.staff.get(revision.clone(), || {
                    humfolio_score::render_staff_svg(mel, chord_slice, &s.project.title, 4)
                        .unwrap_or_default()
                })
            }
            _ => String::new(),
        };
        let is_recording = c.is_recording();
        let rec_peaks = if is_recording {
            c.recording_live_peaks()
        } else {
            Vec::new()
        };
        let score_range = views::score_range(
            &draft_notes,
            if c.step == StepPage::Edit {
                c.playhead_tick()
            } else {
                None
            },
            c.session.selected_event_id.as_deref(),
            meter,
        );
        viewport.set((
            score_range.0,
            score_range.1,
            draft_notes
                .last()
                .and_then(|note| note.end_tick())
                .unwrap_or(0),
        ));
        let ui = UiSnapshot {
            timeline_ticks,
            score_range,
            audition_source: c.audition_source,
            cat: c.catalog(),
            prefs_view: c.prefs().view,
            show_names: c.prefs().show_note_names,
            svg_markup: if c.step == StepPage::Edit {
                cache.score.get(
                    format!(
                        "{revision}-{:?}-{:?}-{:?}-{:?}-{:?}",
                        score_range,
                        c.prefs().view,
                        c.prefs().show_note_names,
                        c.session.selected_event_id,
                        c.multi_selected_ids
                    ),
                    || c.render_current_score_svg(score_range),
                )
            } else {
                String::new()
            },
            selected_id: c.session.selected_event_id.clone(),
            is_recording,
            is_playing: c.is_playing_audio(),
            playhead_sec: c.playhead_sec(),
            rec_sec: c.recording_elapsed_sec(),
            rec_wall_sec: c.recording_wall_sec(),
            rec_rms: c.recording_level_rms(),
            rec_peak_rms: c.recording_peak_rms(),
            rec_device_name: c.recording_device_name(),
            rec_stream_lost: c.recording_stream_lost(),
            rec_stream_error: c.recording_stream_error(),
            rec_feedback: c.recording_feedback.clone(),
            rec_live_peaks: rec_peaks,
            waveform_source_label: c.waveform_source_label.clone(),
            preroll_enabled: c.preroll_enabled,
            tempo_tapped: c.tap_timestamps_ms.len() >= 4,
            selected_input_device: c.selected_input_device.clone(),
            input_devices: c.input_devices.clone(),
            bpm: if c.step == StepPage::Record {
                c.selected_bpm
            } else {
                draft.map_or(c.selected_bpm, |d| d.bpm)
            },
            score_settings,
            recording_meter: c.recording_meter(),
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
            arrange_density: c.arrange_density,
            harmony_flavor: c.harmony_flavor,
            selected_instrumentation: c.effective_instrumentation(),
            variation_counter: c.variation_counter,
            chord_palette: if c.step == StepPage::Arrange {
                cache
                    .palette
                    .get(format!("{revision}-{:?}", c.harmony_flavor), || {
                        c.chord_palette_for_active()
                    })
            } else {
                Vec::new()
            },
            lead_timbre: c.lead_timbre,
            transcription_sensitivity: c.transcription_sensitivity,
            sf2_label: c.active_sf2_label.clone(),
            arrange_timeline_svg,
            arrange_staff_svg,
            has_vocal_clip: c.active_prepared_clip.is_some(),
            playback_mode: c.playback_mode,
            has_reliable_beat_map,
            active_job: c.active_job_view(),
            has_audio: c.active_decoded.is_some(),
            total_dur_sec: c.active_duration_sec(),
            saved_projects: if *show_library.read() {
                c.list_saved_projects()
            } else {
                Vec::new()
            },
            diag_json,
        };
        (c.active_locale(), c.step, title, has_draft, ui)
    };
    let zh = active_locale == Locale::Zh;
    let busy = ui.is_recording
        || ui.active_job.as_ref().is_some_and(|job| {
            job.kind != humfolio_desktop::async_job::JobTaskKind::PreRenderCache
        });
    let has_song = ui.active_arrangement_id.is_some();
    let stages = [
        (
            StepPage::Record,
            if zh { "哼唱" } else { ui.cat.step_record },
            true,
        ),
        (
            StepPage::Edit,
            if zh { "主旋律" } else { ui.cat.step_edit },
            has_draft,
        ),
        (
            StepPage::Arrange,
            if zh { "编曲" } else { ui.cat.step_arrange },
            !ui.draft_notes.is_empty() || ui.active_melody_id.is_some(),
        ),
        (
            StepPage::Export,
            if zh { "导出" } else { ui.cat.step_export },
            has_song,
        ),
    ];
    let current = stages
        .iter()
        .position(|(p, _, _)| *p == step)
        .unwrap_or_default();

    rsx! {
        style { {APP_CSS} }
        div {
            class: "shell",
            tabindex: "0",
            onkeydown: move |ev| {
                if *show_library.read() || *show_diag.read() || pending_score.read().is_some() || *show_tap_beat.read() {
                    if ev.key() == Key::Escape {
                        show_library.set(false);
                        show_diag.set(false);
                        pending_score.set(None);
                        show_tap_beat.set(false);
                    }
                    return;
                }
                if busy {return;}
                let mods = ev.modifiers();
                match ev.key() {
                    Key::Escape => {
                        ctrl.write().stop_audio();
                    }
                    Key::Character(ref ch) if ch == " " && (step != StepPage::Record || ui.has_audio) => {
                        ev.prevent_default();
                        if let Err(e) = ctrl.write().toggle_play_pause() {
                            status_msg.set(format!("{e}"));
                        }
                    }
                    Key::Character(ref ch)
                        if step == StepPage::Edit && (ch == "z" || ch == "Z") && (mods.meta() || mods.ctrl()) =>
                    {
                        let op = if mods.shift() { EditOp::Redo } else { EditOp::Undo };
                        if let Err(e) = ctrl.write().apply_edit(op) {
                            status_msg.set(format!("{e}"));
                        }
                    }
                    Key::ArrowLeft if step == StepPage::Edit => {ctrl.write().select_adjacent_note(-1);}
                    Key::ArrowRight if step == StepPage::Edit => {ctrl.write().select_adjacent_note(1);}
                    _ => {}
                }
            },
            header { class: "topbar",
                div { class: "brand",
                    img { class: "brand-logo", src: "{logo_uri}", alt: "{BRAND_NAME}", width: "32", height: "32" }
                    span { "{BRAND_NAME}" }
                }
                nav { class: "steps", aria_label: if zh {"创作步骤"} else {"Steps"},
                    for (index, (page, label, ready)) in stages.into_iter().enumerate() {
                        if index > 0 { span { class: "connector" } }
                        button {
                            class: if page == step { "step current" } else if index < current { "step done" } else { "step" },
                            aria_current: if page == step { "step" } else { "false" },
                            disabled: busy || !ready,
                            onclick: move |_| go(ctrl, status_msg, page),
                            span { if index < current { {icon("check")} } else { "{index + 1}" } }
                            "{label}"
                        }
                    }
                }
                div { class: "toolbar-right",
                    button { class: "plain", disabled: busy,
                        onclick: move |_| {
                            if let Some(ref name) = title {save_title_input.set(name.clone());}
                            show_library.set(true);
                        },
                        {icon("folder")} if zh {"作品库"} else {"Library"}
                    }
                    button { class: "plain", disabled: busy, title: if zh {"设置"} else {"Settings"},
                        onclick: move |_| show_diag.set(true), {icon("settings")}
                    }
                }
            }
            main { class: "content",
                if !*show_diag.read() { {views::preference_warning(ctrl, active_locale)} }
                if !status_msg.read().is_empty() {
                    div { class: "status", role: "status",
                        span { "{status_msg}" }
                        button { class: "plain", onclick: move |_| status_msg.set(String::new()), "×" }
                    }
                }
                if step == StepPage::Record {
                    {render_record_step(ctrl, status_msg, &ui)}
                }
                if step == StepPage::Edit {
                    {render_edit_step(ctrl, status_msg, pending_score, &ui)}
                }
                if step == StepPage::Arrange {
                    {render_arrange_step(ctrl, status_msg, show_tap_beat, show_staff_in_arrange, &ui)}
                }
                if step == StepPage::Export {
                    {render_export_step(ctrl, status_msg, &ui)}
                }

                {render_modals(ctrl, status_msg, show_library, show_diag, pending_score, show_tap_beat, save_title_input, &ui)}
            }
        }
    }
}
