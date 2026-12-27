#![forbid(unsafe_code)]

//! Humfolio Dioxus Desktop `0.7.x` offline application entrypoint (`02 D2 / WP-08`).

use std::path::PathBuf;

use dioxus::prelude::*;
use humfolio_audio::AuditionSource;
use humfolio_core::{EditOp, ExportFormat, Locale, ScoreView, Style, BRAND_NAME};
use humfolio_desktop::{AppController, StepPage};
use humfolio_project::DataDir;

fn main() {
    dioxus::launch(App);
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

    let (cat, active_locale, prefs_view, show_names, step, rev, title, saved, svg_markup, selected_id) = {
        let c = ctrl.read();
        let snap = c.current_snapshot().ok();
        let rev = snap.as_ref().map(|s| s.project.rev).unwrap_or(0);
        let title = snap
            .as_ref()
            .map(|s| s.project.title.clone())
            .unwrap_or_else(|| c.catalog().demo_title.to_string());
        let saved = snap.as_ref().is_some_and(|s| s.project.saved);
        let svg = c.render_current_score_svg((0, 15_360));
        (
            c.catalog(),
            c.active_locale(),
            c.prefs().view,
            c.prefs().show_note_names,
            c.step,
            rev,
            title,
            saved,
            svg,
            c.session.selected_event_id.clone(),
        )
    };

    rsx! {
        style { {APP_CSS} }
        div { class: "shell",
            header { class: "topbar",
                div { class: "brand", "{BRAND_NAME}" }
                nav { class: "steps",
                    button {
                        class: if step == StepPage::Record { "step active" } else { "step" },
                        onclick: move |_| ctrl.write().step = StepPage::Record,
                        "{cat.step_record}"
                    }
                    button {
                        class: if step == StepPage::Edit { "step active" } else { "step" },
                        onclick: move |_| ctrl.write().step = StepPage::Edit,
                        "{cat.step_edit}"
                    }
                    button {
                        class: if step == StepPage::Arrange { "step active" } else { "step" },
                        onclick: move |_| ctrl.write().step = StepPage::Arrange,
                        "{cat.step_arrange}"
                    }
                    button {
                        class: if step == StepPage::Export { "step active" } else { "step" },
                        onclick: move |_| ctrl.write().step = StepPage::Export,
                        "{cat.step_export}"
                    }
                }
                div { class: "toolbar-right",
                    span { class: "badge", if saved { "{cat.state_saved}" } else { "{cat.state_unsaved}" } }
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
                section { class: "card",
                    div { class: "row-between",
                        h1 { "{title} (rev {rev})" }
                        span { class: "muted", "{cat.local_privacy_notice}" }
                    }
                    if !status_msg.read().is_empty() {
                        p { class: "status", "{status_msg}" }
                    }

                    div { class: "controls",
                        button {
                            onclick: move |_| {
                                let next = if prefs_view == ScoreView::PitchRoll {
                                    ScoreView::Staff
                                } else {
                                    ScoreView::PitchRoll
                                };
                                ctrl.write().switch_view(next);
                            },
                            if prefs_view == ScoreView::PitchRoll { "Staff View" } else { "PitchRoll View" }
                        }
                        button {
                            onclick: move |_| ctrl.write().toggle_note_names(),
                            if show_names { "Hide A-G" } else { "Show A-G" }
                        }
                        button {
                            onclick: move |_| ctrl.write().play_normal(AuditionSource::PianoGuide),
                            "Play"
                        }
                        button {
                            onclick: move |_| {
                                if let Some(eid) = selected_id.clone() {
                                    let res = ctrl.write().apply_edit(EditOp::ShiftPitch {
                                        event_id: eid,
                                        semitones: -1,
                                    });
                                    match res {
                                        Ok(r) => status_msg.set(format!("Shifted -1 st (rev {r})")),
                                        Err(e) => status_msg.set(format!("{e}")),
                                    }
                                }
                            },
                            "-1 Semitone"
                        }
                        button {
                            onclick: move |_| {
                                let res = ctrl.write().apply_edit(EditOp::Undo);
                                if let Err(e) = res {
                                    status_msg.set(format!("{e}"));
                                }
                            },
                            "Undo"
                        }
                        button {
                            class: "primary",
                            onclick: move |_| {
                                let res = ctrl.write().lock_and_arrange(Style::LightPop, 41);
                                match res {
                                    Ok((m, a)) => status_msg.set(format!(
                                        "Locked v{} & arranged {:?}",
                                        m.version_no(),
                                        a.style
                                    )),
                                    Err(e) => status_msg.set(format!("{e}")),
                                }
                            },
                            "{cat.lock_and_arrange}"
                        }
                        button {
                            onclick: move |_| {
                                let out = PathBuf::from("humfolio-export.pdf");
                                let res = ctrl.write().export_artifact(ExportFormat::Pdf, &out, None);
                                match res {
                                    Ok(p) => status_msg.set(format!("Exported PDF -> {}", p.display())),
                                    Err(e) => status_msg.set(format!("{e}")),
                                }
                            },
                            "{cat.export_print_pdf}"
                        }
                    }

                    div { class: "score-canvas", dangerous_inner_html: "{svg_markup}" }
                }
            }
        }
    }
}

const APP_CSS: &str = r#"
* { box-sizing: border-box; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; }
body { margin: 0; background: #f4f6f9; color: #18222f; }
.shell { min-height: 100vh; display: flex; flex-direction: column; }
.topbar { height: 64px; padding: 0 24px; background: #fff; border-bottom: 1px solid #e2e8f0; display: flex; align-items: center; justify-content: space-between; gap: 12px; }
.brand { font-size: 20px; font-weight: 800; color: #183b53; letter-spacing: -0.4px; }
.steps { display: flex; gap: 8px; }
.step { border: 1px solid #cbd5e1; background: #fff; padding: 6px 14px; border-radius: 999px; cursor: pointer; font-weight: 600; }
.step.active { background: #183b53; color: #fff; border-color: #183b53; }
.toolbar-right { display: flex; align-items: center; gap: 10px; }
.badge { font-size: 12px; padding: 3px 10px; border-radius: 999px; background: #d5eee8; color: #123f38; font-weight: 600; }
.content { padding: 24px; max-width: 1120px; width: 100%; margin: 0 auto; }
.card { background: #fff; border: 1px solid #e2e8f0; border-radius: 14px; padding: 20px; }
.row-between { display: flex; justify-content: space-between; align-items: center; flex-wrap: wrap; gap: 8px; }
.muted { color: #64748b; font-size: 13px; }
.status { background: #eef6ff; color: #1e3a8a; padding: 8px 12px; border-radius: 8px; font-size: 13px; }
.controls { display: flex; flex-wrap: wrap; gap: 8px; margin: 14px 0; }
button { padding: 8px 14px; border-radius: 8px; border: 1px solid #cbd5e1; background: #fff; cursor: pointer; font-weight: 600; }
button.primary { background: #247265; color: #fff; border-color: #247265; }
.score-canvas { overflow-x: auto; border: 1px solid #e2e8f0; border-radius: 10px; padding: 10px; background: #f8fafc; }
"#;
