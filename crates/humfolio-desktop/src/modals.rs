#![forbid(unsafe_code)]

//! Modal dialogs: Project Library, privacy-safe Diagnostic Summary, async `JobDialog`,
//! `RebeatDialog` (with overlap conflict two-choice), and `TapBeatDialog` for `FollowVocal`.

use std::time::{SystemTime, UNIX_EPOCH};

use dioxus::prelude::*;
use humfolio_core::{
    EditOp, ErrorCode, ExportFormat, KeyMode, KeySignature, Locale, Meter, OverlapResolution,
};
use humfolio_desktop::AppController;
use uuid::Uuid;

use crate::views::UiSnapshot;

const KEY_OPTIONS: &[(KeySignature, &str)] = &[
    (KeySignature::new(0, KeyMode::Major, 0), "C Major"),
    (KeySignature::new(5, KeyMode::Major, -1), "F Major (b)"),
    (KeySignature::new(7, KeyMode::Major, 1), "G Major (#)"),
    (KeySignature::new(2, KeyMode::Major, 2), "D Major (##)"),
    (KeySignature::new(9, KeyMode::Minor, 0), "A Minor"),
];

#[expect(
    clippy::too_many_arguments,
    reason = "modal host mounts independent dialog toggle signals alongside controller state"
)]
pub fn render_modals(
    mut ctrl: Signal<AppController>,
    mut status_msg: Signal<String>,
    mut show_library: Signal<bool>,
    mut show_diag: Signal<bool>,
    mut show_rebeat: Signal<bool>,
    mut show_tap_beat: Signal<bool>,
    mut save_title_input: Signal<String>,
    ui: &UiSnapshot,
) -> Element {
    let zh = ui.cat.locale == Locale::Zh;
    let active_locale = ui.cat.locale;
    let mut target_meter = use_signal(|| ui.meter);
    let mut target_key_idx = use_signal(|| 0usize);
    let mut overlap_err = use_signal(|| Option::<String>::None);
    let mut tap_beats_ms = use_signal(Vec::<u64>::new);

    rsx! {
        // Non-blocking background JobDialog
        if let Some(ref job) = ui.active_job {
            {
                let pct = (f64::from(job.progress) * 100.0).clamp(5.0, 100.0);
                rsx! {
                    div { class: "modal-backdrop",
                        div { class: "modal", role: "dialog", aria_modal: "true", aria_label: "Background Job Progress",
                            h3 { if zh {"正在提取主旋律…"} else {"Extracting melody…"} }
                            div { class: "progress-bar",
                                div { class: "progress-fill", style: format!("width: {pct:.0}%;") }
                            }
                            p { class: "muted", "{pct:.0}%" }
                            button {
                                class: "danger",
                                onclick: move |_| {
                                    ctrl.write().cancel_async_job();
                                    status_msg.set(String::new());
                                },
                                if zh {"取消"} else {"Cancel"}
                            }
                        }
                    }
                }
            }
        }

        // Meter / Key re-grid preview & overlap two-choice modal
        if *show_rebeat.read() {
            div { class: "modal-backdrop",
                div { class: "modal", role: "dialog", aria_modal: "true", aria_label: "Meter and Key Signature",
                    h3 { if zh {"拍号与调号"} else {"Meter / Key Signature (Spelling Only)"} }
                    p { class: "muted", if zh {"更改调号只会改变记谱方式，实际音高保持不变。"} else {"Changing key changes pitch spelling only — sounding MIDI pitches are never transposed."} }
                    div { class: "controls",
                        button {
                            class: if *target_meter.read() == Meter::FourFour { "primary" } else { "" },
                            onclick: move |_| target_meter.set(Meter::FourFour),
                            "4/4"
                        }
                        button {
                            class: if *target_meter.read() == Meter::ThreeFour { "primary" } else { "" },
                            onclick: move |_| target_meter.set(Meter::ThreeFour),
                            "3/4"
                        }
                    }
                    div { class: "controls",
                        for (idx, (_, label)) in KEY_OPTIONS.iter().enumerate() {
                            button {
                                class: if *target_key_idx.read() == idx { "primary" } else { "" },
                                onclick: move |_| target_key_idx.set(idx),
                                "{label}"
                            }
                        }
                    }
                    if let Some(ref conflict) = *overlap_err.read() {
                        div { class: "warn-bar", role: "alert",
                            strong { if zh {"音符出现重叠"} else {"Overlap conflict: {conflict}"} }
                            div { class: "controls",
                                button {
                                    class: "primary",
                                    onclick: move |_| {
                                        let m = *target_meter.read();
                                        let ks = KEY_OPTIONS.get(*target_key_idx.read()).map(|k| k.0);
                                        match ctrl.write().apply_edit(EditOp::RebeatCommit {
                                            meter: Some(m),
                                            key_sig: ks,
                                            downbeat_offset: None,
                                            anchors: vec![],
                                            overlap_resolution: OverlapResolution::ShortenPrevious,
                                        }) {
                                            Ok(_) => {
                                                overlap_err.set(None);
                                                show_rebeat.set(false);
                                                status_msg.set(String::new());
                                            }
                                            Err(e) => status_msg.set(format!("{e}")),
                                        }
                                    },
                                    if zh {"缩短前一个音符"} else {"Shorten Previous Note"}
                                }
                                button {
                                    onclick: move |_| {
                                        overlap_err.set(None);
                                        show_rebeat.set(false);
                                    },
                                    if zh {"取消调整"} else {"Abort Rebeat"}
                                }
                            }
                        }
                    } else {
                        div { class: "controls",
                            button {
                                class: "primary",
                                onclick: move |_| {
                                    let m = *target_meter.read();
                                    let ks = KEY_OPTIONS.get(*target_key_idx.read()).map(|k| k.0);
                                    match ctrl.write().apply_edit(EditOp::RebeatCommit {
                                        meter: Some(m),
                                        key_sig: ks,
                                        downbeat_offset: None,
                                        anchors: vec![],
                                        overlap_resolution: OverlapResolution::PauseOnConflict,
                                    }) {
                                        Ok(_) => {
                                            show_rebeat.set(false);
                                            status_msg.set(String::new());
                                        }
                                        Err(e) if e.code == ErrorCode::NoteOverlap => {
                                            overlap_err.set(Some(e.message));
                                        }
                                        Err(e) => status_msg.set(format!("{e}")),
                                    }
                                },
                                if zh {"应用"} else {"Apply"}
                            }
                            button { onclick: move |_| { overlap_err.set(None); show_rebeat.set(false); }, if zh {"关闭"} else {"Close"} }
                        }
                    }
                }
            }
        }

        // FollowVocal tap-beat phrase alignment dialog (`UpdateBeatMap`)
        if *show_tap_beat.read() {
            {
                let is_zh = ui.cat.locale == Locale::Zh;
                let tap_count = tap_beats_ms.read().len();
                rsx! {
                    div { class: "modal-backdrop",
                        div { class: "modal", role: "dialog", aria_modal: "true", aria_label: "Tap Beat Align",
                            h3 {
                                if is_zh { "对齐原声节拍（开启「跟随原唱」与混音）" } else { "Align Vocal Beat Map (FollowVocal)" }
                            }
                            p { class: "muted",
                                if is_zh {
                                    "你可以直接按人声音符时间自动对齐，或手动点击至少 2 次小节重拍来生成节拍映射（不会改动主旋律音符）。"
                                } else {
                                    "Auto-align from recorded vocal note timings, or tap at least 2 bar downbeats to build a strictly monotonic BeatMap without altering melody notes."
                                }
                            }
                            div { class: "controls",
                                button {
                                    class: "primary",
                                    disabled: ui.active_melody_id.is_none(),
                                    onclick: move |_| match ctrl.write().auto_align_beat_map_from_melody() {
                                        Ok(bm) => {
                                            tap_beats_ms.write().clear();
                                            let p95 = bm.residual_p95_ms.unwrap_or(0.0);
                                            if bm.quality == humfolio_core::BeatMapQuality::Reliable {
                                                show_tap_beat.set(false);
                                                status_msg.set(if is_zh {
                                                    format!("已自动对齐原声节拍（P95 偏差 {p95:.0} ms），已切至「跟随原唱」模式")
                                                } else {
                                                    format!("Auto-aligned BeatMap (P95 {p95:.0} ms); FollowVocal enabled")
                                                });
                                            } else {
                                                status_msg.set(if is_zh {
                                                    format!("自动对齐偏差过大（P95 {p95:.0} ms > 100 ms），请改用下方手动点拍")
                                                } else {
                                                    format!("Auto-align residual too high (P95 {p95:.0} ms > 100 ms); tap downbeats manually")
                                                });
                                            }
                                        }
                                        Err(e) => status_msg.set(format!("{e}")),
                                    },
                                    if is_zh { "按人声音符自动对齐" } else { "Auto-Align from Vocal" }
                                }
                            }
                            div { class: "controls",
                                button {
                                    onclick: move |_| {
                                        let now = now_millis();
                                        tap_beats_ms.write().push(now);
                                    },
                                    if is_zh { "手动点拍 ({tap_count})" } else { "Tap Downbeat ({tap_count})" }
                                }
                                button {
                                    disabled: tap_count < 2,
                                    onclick: move |_| {
                                        let taps = tap_beats_ms.read().clone();
                                        match ctrl.write().commit_beat_map_from_taps(&taps) {
                                            Ok(_) => {
                                                tap_beats_ms.write().clear();
                                                show_tap_beat.set(false);
                                                status_msg.set(if is_zh {
                                                    "已提交节拍映射，已切至「跟随原唱」模式".into()
                                                } else {
                                                    "Committed BeatMap; FollowVocal enabled".into()
                                                });
                                            }
                                            Err(e) => status_msg.set(format!("{e}")),
                                        }
                                    },
                                    if is_zh { "提交节拍映射" } else { "Commit BeatMap" }
                                }
                                button {
                                    onclick: move |_| {
                                        tap_beats_ms.write().clear();
                                        show_tap_beat.set(false);
                                    },
                                    if is_zh { "关闭" } else {"Close"}
                                }
                            }
                        }
                    }
                }
            }
        }

        if *show_library.read() {
            div { class: "modal-backdrop",
                div { class: "modal", role: "dialog", aria_modal: "true", aria_label: "Project Library",
                    h3 { if zh {"作品库"} else {"Library"} }
                    if ctrl.read().active_project_id.is_some() { div { class: "controls",
                        input {
                            aria_label: "Project Title",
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
                                        Ok(_) => {show_library.set(false); status_msg.set(if zh {format!("已保存「{t}」")} else {format!("Saved {t}")});},
                                        Err(e) => status_msg.set(format!("{e}")),
                                    }
                                }
                            },
                            if zh {"保存当前作品"} else {"Save current"}
                        }
                    }
                    }
                    if ui.saved_projects.is_empty() {
                        p { class:"muted",if zh {"保存后的作品会显示在这里。"} else {"Saved projects appear here."} }
                    } else { p { class: "muted", "{ui.cat.delete_confirm_note}" } }
                    for p in ui.saved_projects.iter() {
                        {
                            let pid_open = p.project_id.clone();
                            let pid_del = p.project_id.clone();
                            rsx! {
                                div { class: "row-between lib-row",
                                    span { "{p.title}" }
                                    div { class: "controls",
                                        button {
                                            onclick: move |_| {
                                                let result=ctrl.write().open_saved_project(&pid_open);
                                                if result.is_ok() {show_library.set(false);}
                                                crate::views::report(status_msg,result,active_locale);
                                            },
                                            if zh {"打开"} else {"Open"}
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
                                            if zh {"删除"} else {"Delete"}
                                        }
                                    }
                                }
                            }
                        }
                    }
                    button { onclick: move |_| show_library.set(false), if zh {"关闭"} else {"Close"} }
                }
            }
        }

        if *show_diag.read() {
            div { class: "modal-backdrop",
                div { class: "modal", role: "dialog", aria_modal: "true", aria_label: "Diagnostic Summary",
                    h3 { if zh {"设置"} else {"Settings"} }
                    label { class:"controls", if zh {"语言"} else {"Language"}
                        select { value: "{active_locale.code()}",
                            onchange: move |ev| {
                                if let Some(loc)=Locale::from_tag(&ev.value()){ctrl.write().switch_language(loc);}
                            },
                            for loc in Locale::ALL { option {value:"{loc.code()}", selected:loc==active_locale,"{loc.autonym()}"} }
                        }
                    }
                    details {class:"options",summary { if zh {"诊断信息"} else {"Diagnostics"} }
                        pre { class: "diag-pre", "{ui.diag_json}" }
                    }
                    button { onclick: move |_| show_diag.set(false), if zh {"关闭"} else {"Close"} }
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
    ctrl.write().stop_audio();
    if let Some(raw_path) = rfd::FileDialog::new()
        .set_file_name(default_name)
        .add_filter(ext, &[ext])
        .save_file()
    {
        let safe_path = AppController::collision_safe_path(&raw_path.with_extension(ext));
        let mut c = ctrl.write();
        let bm = c.current_snapshot().ok().and_then(|s| {
            let active_mid = s.project.active_melody_id.as_deref();
            s.beat_maps
                .iter()
                .rev()
                .find(|b| active_mid.is_some_and(|mid| b.is_reliable_for(mid)))
                .cloned()
                .or_else(|| s.beat_maps.last().cloned())
        });
        match c.export_artifact(fmt, &safe_path, bm.as_ref()) {
            Ok(p) => status_msg.set(if c.active_locale() == Locale::Zh {
                format!("已导出到 {}", p.display())
            } else {
                format!("Saved to {}", p.display())
            }),
            Err(e) => status_msg.set(format!("{e}")),
        }
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
