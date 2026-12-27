#![forbid(unsafe_code)]

//! Modal dialogs (Project Library & privacy-safe Diagnostic Summary) and native save dialog.

use dioxus::prelude::*;
use humfolio_core::ExportFormat;
use humfolio_desktop::AppController;
use uuid::Uuid;

use crate::views::UiSnapshot;

pub fn render_modals(
    mut ctrl: Signal<AppController>,
    mut status_msg: Signal<String>,
    mut show_library: Signal<bool>,
    mut show_diag: Signal<bool>,
    mut save_title_input: Signal<String>,
    ui: &UiSnapshot,
) -> Element {
    rsx! {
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
                    p { class: "muted", "{ui.cat.delete_confirm_note}" }
                    for p in ui.saved_projects.iter() {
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
                                                let outcome = ctrl.write().service_mut().delete_project(
                                                    &format!("del_{}", Uuid::new_v4().simple()),
                                                    &pid_del,
                                                    true,
                                                );
                                                if let Err(error) = outcome {
                                                    status_msg.set(format!("{error}"));
                                                }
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

        if *show_diag.read() {
            div { class: "modal-backdrop",
                div { class: "modal",
                    h3 { "Diagnostic Summary (Privacy Preview)" }
                    pre { class: "diag-pre", "{ui.diag_json}" }
                    button { onclick: move |_| show_diag.set(false), "Close" }
                }
            }
        }
    }
}

pub fn export_with_dialog(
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
