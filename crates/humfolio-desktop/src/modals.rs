#![forbid(unsafe_code)]

//! Modal dialogs: Project Library, privacy-safe Diagnostic Summary, async `JobDialog`,
//! `RebeatDialog` (with overlap conflict two-choice), and `TapBeatDialog` for `FollowVocal`.

use std::time::{SystemTime, UNIX_EPOCH};

use dioxus::prelude::*;
use humfolio_core::{
    EditOp, ErrorCode, ExportFormat, KeyMode, KeySignature, Locale, Meter, OverlapResolution,
    TICKS_PER_QUARTER,
};
use humfolio_desktop::AppController;

use crate::views::UiSnapshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScoreSettings {
    pub meter: Meter,
    pub key_sig: KeySignature,
    pub pickup_ticks: u64,
}

impl ScoreSettings {
    pub const fn with_meter(self, meter: Meter) -> Self {
        Self {
            meter,
            pickup_ticks: self.pickup_ticks % meter.bar_ticks(),
            ..self
        }
    }

    pub fn edit(self, overlap_resolution: OverlapResolution) -> EditOp {
        EditOp::RebeatCommit {
            meter: Some(self.meter),
            key_sig: Some(self.key_sig),
            downbeat_offset: Some(self.pickup_ticks % self.meter.bar_ticks()),
            anchors: Vec::new(),
            overlap_resolution,
        }
    }
}

fn pickup_options(meter: Meter, current_ticks: u64) -> Vec<u64> {
    let bar = meter.bar_ticks();
    let mut options: Vec<u64> = (0..bar).step_by(240).collect();
    let current = current_ticks % bar;
    if !options.contains(&current) {
        options.push(current);
        options.sort_unstable();
    }
    options
}

fn pickup_label(ticks: u64, locale: Locale) -> String {
    let zh = locale == Locale::Zh;
    if ticks == 0 {
        return if zh {
            "无弱起".into()
        } else {
            "No pickup".into()
        };
    }
    let whole = ticks / TICKS_PER_QUARTER;
    let rem = ticks % TICKS_PER_QUARTER;
    match rem {
        0 if zh => format!("{whole} 拍"),
        0 if whole == 1 => "1 beat".into(),
        0 => format!("{whole} beats"),
        r if r == TICKS_PER_QUARTER / 2 && zh => format!("{whole}.5 拍"),
        r if r == TICKS_PER_QUARTER / 2 => format!("{whole}.5 beats"),
        r if r == TICKS_PER_QUARTER / 4 && zh => format!("{whole}.25 拍"),
        r if r == TICKS_PER_QUARTER / 4 => format!("{whole}.25 beats"),
        r if r == 3 * TICKS_PER_QUARTER / 4 && zh => format!("{whole}.75 拍"),
        r if r == 3 * TICKS_PER_QUARTER / 4 => format!("{whole}.75 beats"),
        r => {
            let hundredths = r * 100 / TICKS_PER_QUARTER;
            if zh {
                format!("{whole}.{hundredths:02} 拍")
            } else {
                format!("{whole}.{hundredths:02} beats")
            }
        }
    }
}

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
    mut pending_score: Signal<Option<ScoreSettings>>,
    mut show_tap_beat: Signal<bool>,
    mut save_title_input: Signal<String>,
    ui: &UiSnapshot,
) -> Element {
    let zh = ui.cat.locale == Locale::Zh;
    let active_locale = ui.cat.locale;
    let mut overlap_err = use_signal(|| Option::<String>::None);
    let mut tap_beats_ms = use_signal(Vec::<u64>::new);
    let mut tap_beat_err = use_signal(|| Option::<String>::None);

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
                                    crate::views::report(status_msg, ctrl.write().cancel_async_job(), active_locale);
                                },
                                if zh {"取消"} else {"Cancel"}
                            }
                        }
                    }
                }
            }
        }

        // Meter / Pickup / Key re-grid preview & overlap two-choice modal
        if let Some(settings) = *pending_score.read() {
            div { class: "modal-backdrop",
                div { class: "modal", role: "dialog", aria_modal: "true", aria_label: "Meter, Pickup, and Key Signature",
                    h3 { if zh {"拍号、弱起与调号"} else {"Meter, Pickup & Key Signature"} }
                    p { class: "muted", if zh {"调整拍号或弱起只会重排小节线，更改调号只改变记谱方式，实际音高与节奏保持不变。"} else {"Meter and pickup move bar lines only; key changes pitch spelling only — sounding notes are never moved or transposed."} }
                    div { class: "controls",
                        button {
                            class: if settings.meter == Meter::FourFour { "primary" } else { "" },
                            onclick: move |_| {
                                overlap_err.set(None);
                                pending_score.set(Some(settings.with_meter(Meter::FourFour)));
                            },
                            "4/4"
                        }
                        button {
                            class: if settings.meter == Meter::ThreeFour { "primary" } else { "" },
                            onclick: move |_| {
                                overlap_err.set(None);
                                pending_score.set(Some(settings.with_meter(Meter::ThreeFour)));
                            },
                            "3/4"
                        }
                    }
                    label { class: "controls",
                        if zh { "弱起" } else { "Pickup" }
                        select {
                            aria_label: if zh { "弱起长度" } else { "Pickup length" },
                            value: "{settings.pickup_ticks}",
                            onchange: move |ev| {
                                if let Ok(ticks) = ev.value().parse::<u64>() {
                                    overlap_err.set(None);
                                    pending_score.set(Some(ScoreSettings {
                                        pickup_ticks: ticks % settings.meter.bar_ticks(),
                                        ..settings
                                    }));
                                }
                            },
                            for ticks in pickup_options(settings.meter, settings.pickup_ticks) {
                                {
                                    let label = pickup_label(ticks, active_locale);
                                    rsx! {
                                        option {
                                            value: "{ticks}",
                                            selected: ticks == settings.pickup_ticks,
                                            "{label}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                    div { class: "controls",
                        for &(ks, label) in KEY_OPTIONS {
                            button {
                                class: if settings.key_sig == ks { "primary" } else { "" },
                                onclick: move |_| {
                                    overlap_err.set(None);
                                    pending_score.set(Some(ScoreSettings {
                                        key_sig: ks,
                                        ..settings
                                    }));
                                },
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
                                        match ctrl.write().apply_edit(settings.edit(OverlapResolution::ShortenPrevious)) {
                                            Ok(_) => {
                                                overlap_err.set(None);
                                                pending_score.set(None);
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
                                        pending_score.set(None);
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
                                    match ctrl.write().apply_edit(settings.edit(OverlapResolution::PauseOnConflict)) {
                                        Ok(_) => {
                                            overlap_err.set(None);
                                            pending_score.set(None);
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
                            button { onclick: move |_| { overlap_err.set(None); pending_score.set(None); }, if zh {"关闭"} else {"Close"} }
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
                let mut finish_alignment = move |result: humfolio_core::Result<humfolio_core::BeatMap>| {
                    let mut dialog_open = *show_tap_beat.read();
                    let mut dialog_err = tap_beat_err.read().clone();
                    let message = {
                        let mut taps = tap_beats_ms.write();
                        apply_alignment_result(
                            result,
                            active_locale,
                            TapBeatDialogState {
                                taps_ms: &mut taps,
                                open: &mut dialog_open,
                                error: &mut dialog_err,
                            },
                        )
                    };
                    if !dialog_open {
                        show_tap_beat.set(false);
                    }
                    tap_beat_err.set(dialog_err);
                    status_msg.set(message);
                };
                rsx! {
                    div { class: "modal-backdrop",
                        div { class: "modal", role: "dialog", aria_modal: "true", aria_label: "Tap Beat Align",
                            h3 {
                                if is_zh { "对齐原声节拍（开启「跟随原唱」与混音）" } else { "Align Vocal Beat Map (FollowVocal)" }
                            }
                            p { class: "muted",
                                if is_zh {
                                    "可按人声起音自动对齐。手动点拍时，从第一小节开始，每小节第一拍点一次，最后一小节结束时再点一次。"
                                } else {
                                    "Auto-align from vocal onsets, or tap the first beat of each bar and once more at the end of the last bar."
                                }
                            }
                            if let Some(ref err) = *tap_beat_err.read() {
                                div { class: "warn-bar", role: "alert", "{err}" }
                            }
                            div { class: "controls",
                                button {
                                    class: "primary",
                                    disabled: ui.active_melody_id.is_none(),
                                    onclick: move |_| finish_alignment(ctrl.write().auto_align_beat_map_from_melody()),
                                    if is_zh { "按人声音符自动对齐" } else { "Auto-Align from Vocal" }
                                }
                            }
                            div { class: "controls",
                                button {
                                    onclick: move |_| {
                                        let now = now_millis();
                                        tap_beat_err.set(None);
                                        tap_beats_ms.write().push(now);
                                    },
                                    if is_zh { "手动点拍 ({tap_count})" } else { "Tap Downbeat ({tap_count})" }
                                }
                                button {
                                    disabled: tap_count < 2,
                                    onclick: move |_| {
                                        let taps = tap_beats_ms.read().clone();
                                        finish_alignment(ctrl.write().commit_beat_map_from_taps(&taps));
                                    },
                                    if is_zh { "提交节拍映射" } else { "Commit BeatMap" }
                                }
                                button {
                                    onclick: move |_| {
                                        tap_beats_ms.write().clear();
                                        tap_beat_err.set(None);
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
                            let question = if zh {
                                format!("永久删除「{}」？此操作无法撤销。", p.title)
                            } else {
                                format!("Permanently delete “{}”? This cannot be undone.", p.title)
                            };
                            let scope = ui.cat.delete_confirm_note;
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
                                                let decision = rfd::MessageDialog::new()
                                                    .set_title(if zh { "确认删除作品" } else { "Confirm deletion" })
                                                    .set_description(format!("{question}\n\n{scope}"))
                                                    .set_level(rfd::MessageLevel::Warning)
                                                    .set_buttons(rfd::MessageButtons::YesNo)
                                                    .show();
                                                let outcome = ctrl.write().delete_saved_project(&pid_del, decision);
                                                crate::views::report(status_msg, outcome, active_locale);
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
                    {crate::views::preference_warning(ctrl, active_locale)}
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
        match c.export_artifact(fmt, &safe_path, None) {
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

struct TapBeatDialogState<'a> {
    taps_ms: &'a mut Vec<u64>,
    open: &'a mut bool,
    error: &'a mut Option<String>,
}

fn apply_alignment_result(
    result: humfolio_core::Result<humfolio_core::BeatMap>,
    locale: Locale,
    state: TapBeatDialogState<'_>,
) -> String {
    let is_zh = locale == Locale::Zh;
    match result {
        Err(error) => {
            let message = error.to_string();
            *state.error = Some(message.clone());
            message
        }
        Ok(map) => {
            state.taps_ms.clear();
            *state.error = None;
            *state.open = false;
            match (map.quality, map.residual_p95_ms, is_zh) {
                (humfolio_core::BeatMapQuality::Reliable, Some(ms), true) => {
                    format!("已对齐原声（P95 偏差 {ms:.0} ms），已切至「跟随原唱」。")
                }
                (humfolio_core::BeatMapQuality::Reliable, Some(ms), false) => {
                    format!("Follow Vocal enabled (P95 error {ms:.0} ms).")
                }
                (_, Some(ms), true) => {
                    format!("偏差过大（P95 偏差 {ms:.0} ms），已切至按谱匀速。请重新点拍。")
                }
                (_, Some(ms), false) => format!(
                    "Timing error is too high (P95 {ms:.0} ms). Using steady tempo. Tap again to realign."
                ),
                (_, None, true) => "起音不足或点拍未覆盖整曲，已切至按谱匀速。".into(),
                (_, None, false) => {
                    "Not enough vocal onsets or taps to verify the entire song. Using steady tempo."
                        .into()
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use humfolio_core::{BeatAnchor, BeatMap, ErrorCode, HumfolioError, Locale};

    use super::{apply_alignment_result, TapBeatDialogState};

    #[test]
    fn correcting_the_pickup_preserves_the_key_and_is_one_undo_step() {
        use super::{
            AppController, EditOp, KeyMode, KeySignature, Meter, OverlapResolution, ScoreSettings,
        };
        let tmp = tempfile::tempdir().unwrap();
        let dir = humfolio_project::DataDir::at(tmp.path().join("data")).unwrap();
        let mut app = AppController::open(dir, vec![]).unwrap();
        app.load_builtin_demo().unwrap();
        let mut settings = ScoreSettings {
            meter: Meter::ThreeFour,
            key_sig: KeySignature::new(7, KeyMode::Major, 1),
            pickup_ticks: 240,
        };
        let apply = |settings: ScoreSettings| settings.edit(OverlapResolution::PauseOnConflict);
        app.apply_edit(apply(settings)).unwrap();
        let before = app.current_snapshot().unwrap();
        settings.pickup_ticks = 0;
        app.apply_edit(apply(settings)).unwrap();
        let after = app.current_snapshot().unwrap();
        assert_eq!(after.drafts[0].pickup_ticks, 0);
        assert_eq!(after.drafts[0].key_sig, settings.key_sig);
        assert_eq!(after.drafts[0].meter, Meter::ThreeFour);
        assert_eq!(after.drafts[0].notes, before.drafts[0].notes);
        app.apply_edit(EditOp::Undo).unwrap();
        assert_eq!(app.current_snapshot().unwrap().drafts[0].pickup_ticks, 240);
    }

    #[test]
    fn switching_meter_wraps_pickup_and_preserves_key_sig() {
        use super::{KeyMode, KeySignature, Meter, ScoreSettings};
        let key_sig = KeySignature::new(5, KeyMode::Major, -1);
        let original = ScoreSettings {
            meter: Meter::FourFour,
            key_sig,
            pickup_ticks: 1680,
        };
        let switched = original.with_meter(Meter::ThreeFour);
        assert_eq!(switched.meter, Meter::ThreeFour);
        assert_eq!(switched.pickup_ticks, 240);
        assert_eq!(switched.key_sig, key_sig);
    }

    #[test]
    fn pickup_options_keep_existing_sixteenth_and_labels_format_cleanly() {
        use super::{pickup_label, pickup_options, Locale, Meter};
        assert_eq!(
            pickup_options(Meter::FourFour, 360),
            vec![0, 240, 360, 480, 720, 960, 1200, 1440, 1680]
        );
        assert_eq!(
            pickup_options(Meter::ThreeFour, 1680),
            vec![0, 240, 480, 720, 960, 1200]
        );
        assert_eq!(pickup_label(0, Locale::Zh), "无弱起");
        assert_eq!(pickup_label(0, Locale::En), "No pickup");
        assert_eq!(pickup_label(240, Locale::Zh), "0.5 拍");
        assert_eq!(pickup_label(240, Locale::En), "0.5 beats");
        assert_eq!(pickup_label(360, Locale::Zh), "0.75 拍");
        assert_eq!(pickup_label(360, Locale::En), "0.75 beats");
        assert_eq!(pickup_label(480, Locale::Zh), "1 拍");
        assert_eq!(pickup_label(480, Locale::En), "1 beat");
        assert_eq!(pickup_label(960, Locale::Zh), "2 拍");
        assert_eq!(pickup_label(960, Locale::En), "2 beats");
    }

    #[test]
    fn failed_alignment_keeps_taps_and_modal_open() {
        let mut taps = vec![1000, 3500, 6000];
        let mut open = true;
        let mut error = None;
        let msg = apply_alignment_result(
            Err(HumfolioError::new(
                ErrorCode::InvalidBeatMap,
                "Alignment does not cover the arrangement. Use steady tempo.",
            )),
            Locale::En,
            TapBeatDialogState {
                taps_ms: &mut taps,
                open: &mut open,
                error: &mut error,
            },
        );
        assert!(open);
        assert_eq!(taps, vec![1000, 3500, 6000]);
        assert_eq!(error.as_deref(), Some(msg.as_str()));
        assert!(msg.contains("Alignment does not cover"));
    }

    #[test]
    fn successful_alignment_clears_taps_and_closes_modal() {
        let mut taps = vec![1000, 3500, 6000];
        let mut open = true;
        let mut error = Some("previous error".into());
        let map = BeatMap::new(
            "bm1".into(),
            "p1".into(),
            "m1".into(),
            vec![
                BeatAnchor { tick: 0, frame: 0 },
                BeatAnchor {
                    tick: 1920,
                    frame: 120_000,
                },
            ],
            Some(12.0),
            1,
        )
        .unwrap();
        let msg = apply_alignment_result(
            Ok(map),
            Locale::En,
            TapBeatDialogState {
                taps_ms: &mut taps,
                open: &mut open,
                error: &mut error,
            },
        );
        assert!(!open);
        assert!(taps.is_empty());
        assert!(error.is_none());
        assert!(msg.contains("Follow Vocal enabled"));
    }
}
