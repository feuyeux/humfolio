#![forbid(unsafe_code)]

//! Step 1 (`Record / Import`) view with live elapsed timer, RMS level meter, scrolling peak
//! waveform, explicit microphone refresh, and clear post-stop outcome banners.

use std::time::{SystemTime, UNIX_EPOCH};

use dioxus::prelude::*;
use humfolio_core::{Locale, Meter};
use humfolio_desktop::{AppController, RecordingFeedback};
use humfolio_infer::TranscriptionSensitivity;

use crate::views::UiSnapshot;

pub fn render_record_step(
    mut ctrl: Signal<AppController>,
    mut status_msg: Signal<String>,
    save_title_input: Signal<String>,
    ui: &UiSnapshot,
) -> Element {
    let cat = &ui.cat;
    let is_recording = ui.is_recording;
    let is_zh = cat.locale == Locale::Zh;
    let cur_meter = ui.meter;
    let rms_pct = (f64::from(ui.rec_rms) * 260.0).clamp(0.0, 100.0);
    let peak_pct = (f64::from(ui.rec_peak_rms) * 100.0).clamp(0.0, 100.0);
    let display_sec = if ui.rec_sec > 0.05 {
        ui.rec_sec
    } else {
        ui.rec_wall_sec
    };
    let min_progress_pct = (display_sec / 5.0 * 100.0).clamp(0.0, 100.0);
    let remain_sec = (5.0 - display_sec).max(0.0);
    let selected_dev = ui.selected_input_device.clone().unwrap_or_default();
    let stop_label = if is_zh {
        format!("结束录音（{display_sec:.1}s）")
    } else {
        format!("Stop Recording ({display_sec:.1}s)")
    };
    let cancel_label = if is_zh { "取消" } else { "Cancel" };
    let refresh_label = if is_zh {
        "刷新麦克风"
    } else {
        "Refresh Mic"
    };
    let meter_text = if is_zh {
        format!("实时 {rms_pct:.0}% · 峰值 {peak_pct:.0}%")
    } else {
        format!("Live {rms_pct:.0}% · Peak {peak_pct:.0}%")
    };
    let min_hint_text = if display_sec >= 5.0 {
        if is_zh {
            "✓ 已满 5 秒，可随时点击「结束录音」".to_string()
        } else {
            "✓ 5s minimum reached — click Stop Recording anytime".to_string()
        }
    } else if is_zh {
        format!("至少录满 5 秒（还差 {remain_sec:.1}s）")
    } else {
        format!("Minimum 5s ({remain_sec:.1}s left)")
    };
    let captured_frames_label = if is_zh {
        format!("已采集：{:.1}s", ui.rec_sec)
    } else {
        format!("Captured: {:.1}s", ui.rec_sec)
    };
    let wave_bars: &[(f32, f32)] = if ui.is_recording {
        &ui.rec_live_peaks
    } else {
        &ui.waveform_peaks
    };
    let wave_heading = if ui.is_recording {
        if is_zh {
            format!("实时录音波形 · {}", ui.rec_device_name)
        } else {
            format!("Live Input Waveform · {}", ui.rec_device_name)
        }
    } else if ui.waveform_source_label.is_empty() {
        if is_zh {
            "当前波形：暂无音频".to_string()
        } else {
            "Waveform: no audio loaded".to_string()
        }
    } else if is_zh {
        format!("当前波形：{}", ui.waveform_source_label)
    } else {
        format!("Waveform: {}", ui.waveform_source_label)
    };

    let (feedback_class, feedback_role, feedback_text) =
        format_recording_feedback(&ui.rec_feedback, cat.locale);
    let show_confirm_actions = matches!(
        ui.rec_feedback,
        RecordingFeedback::CapturedReady { .. } | RecordingFeedback::CapturedSilent { .. }
    ) && ui.has_audio;
    let is_captured_ready = matches!(ui.rec_feedback, RecordingFeedback::CapturedReady { .. });
    let play_btn_label = if ui.is_playing {
        if is_zh {
            format!("⏹ 停止试听 ({:.1}s)", ui.playhead_sec)
        } else {
            format!("⏹ Stop ({:.1}s)", ui.playhead_sec)
        }
    } else if is_zh {
        "▶ 试听选段".to_string()
    } else {
        "▶ Play Selection".to_string()
    };
    let retake_label = if is_zh {
        "↻ 重新录制"
    } else {
        "↻ Retake"
    };

    rsx! {
        section { class: "card",
            h2 { "{cat.step_record}" }
            div { class: "controls",
                if !ui.is_recording {
                    button {
                        class: "primary",
                        onclick: move |_| {
                            let res = ctrl.write().start_recording();
                            match res {
                                Ok(()) => {
                                    let dev = ctrl.read().recording_device_name();
                                    status_msg.set(if is_zh {
                                        format!("正在通过「{dev}」录音… 请至少唱满 5 秒")
                                    } else {
                                        format!("Recording from '{dev}'... sing for at least 5s")
                                    });
                                }
                                Err(e) => status_msg.set(if is_zh {
                                    format!("无法开始录音：{e}")
                                } else {
                                    format!("Could not start recording: {e}")
                                }),
                            }
                        },
                        "{cat.start_recording}"
                    }
                } else {
                    button {
                        class: "danger",
                        onclick: move |_| match ctrl.write().stop_recording() {
                            Ok(d) => status_msg.set(if is_zh {
                                format!("已结束录音，共录到 {d:.1} 秒，请先试听确认。")
                            } else {
                                format!("Recording stopped: captured {d:.1}s. Listen back to confirm.")
                            }),
                            Err(e) => status_msg.set(if is_zh {
                                format!("录音未完成：{e}")
                            } else {
                                format!("Recording incomplete: {e}")
                            }),
                        },
                        "{stop_label}"
                    }
                    button {
                        onclick: move |_| {
                            ctrl.write().cancel_recording();
                            status_msg.set(if is_zh {
                                "已取消本次录音".into()
                            } else {
                                "Recording cancelled".into()
                            });
                        },
                        "{cancel_label}"
                    }
                }
                select {
                    aria_label: "Microphone Input Device",
                    value: "{selected_dev}",
                    disabled: ui.is_recording,
                    onchange: move |ev| {
                        let val = ev.value();
                        ctrl.write().selected_input_device = if val.is_empty() { None } else { Some(val) };
                    },
                    option { value: "", if is_zh { "默认麦克风" } else { "Default Microphone" } }
                    for dev in ui.input_devices.iter() {
                        option { value: "{dev.name}", selected: dev.name == selected_dev, "{dev.name}" }
                    }
                }
                button {
                    disabled: ui.is_recording,
                    onclick: move |_| match ctrl.write().refresh_input_devices() {
                        Ok(n) => status_msg.set(if is_zh {
                            format!("已检测到 {n} 个输入设备")
                        } else {
                            format!("Detected {n} input device(s)")
                        }),
                        Err(e) => status_msg.set(format!("{e}")),
                    },
                    "{refresh_label}"
                }
                button {
                    class: if ui.preroll_enabled { "primary" } else { "" },
                    disabled: ui.is_recording,
                    onclick: move |_| {
                        let mut c = ctrl.write();
                        c.preroll_enabled = !c.preroll_enabled;
                    },
                    if ui.preroll_enabled { "Pre-roll Click: ON" } else { "Pre-roll Click: OFF" }
                }
                button {
                    disabled: ui.is_recording,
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
                    disabled: ui.is_recording,
                    onclick: move |_| match ctrl.write().load_builtin_demo() {
                        Ok(_) => status_msg.set("Loaded built-in demo".into()),
                        Err(error) => status_msg.set(format!("{error}")),
                    },
                    "Demo: {cat.demo_title}"
                }
            }

            if ui.is_recording {
                div { class: "rec-banner live", role: "status", aria_live: "polite",
                    div { class: "rec-row",
                        span { class: "rec-dot" }
                        strong { if is_zh { "正在录音" } else { "Recording" } }
                        span { class: "rec-timer", "{display_sec:.1}s / 120.0s" }
                        span { class: "muted", "· {ui.rec_device_name}" }
                        div { class: "rms-meter", aria_label: "Input Level",
                            div { class: "rms-fill", style: format!("width: {rms_pct:.0}%;") }
                        }
                        span { class: "muted", "{meter_text}" }
                    }
                    div { class: "rec-row",
                        div { class: "rec-min-bar",
                            div { class: "rec-min-fill", style: format!("width: {min_progress_pct:.0}%;") }
                        }
                        span { strong { "{min_hint_text}" } }
                    }
                    if ui.rec_stream_lost {
                        div {
                            strong {
                                {match ui.rec_stream_error {
                                    Some(ref err) if is_zh => format!("⚠ 麦克风数据流中断：{err}"),
                                    Some(ref err) => format!("⚠ Audio input stream interrupted: {err}"),
                                    None if is_zh => "⚠ 麦克风数据流中断，请结束录音后检查设备。".to_string(),
                                    None => "⚠ Audio input stream interrupted. Stop and check your microphone.".to_string(),
                                }}
                            }
                        }
                    } else if ui.rec_wall_sec > 1.5 && ui.rec_sec < 0.05 {
                        div {
                            strong {
                                if is_zh {
                                    "⚠ 已开始 1.5 秒但尚未收到任何音频数据！请检查 macOS「系统设置 → 隐私与安全性 → 麦克风」是否允许当前终端/应用访问，或切换输入设备。"
                                } else {
                                    "⚠ No audio frames received after 1.5s. Check microphone permission in System Settings or switch input device."
                                }
                            }
                        }
                    } else if ui.rec_wall_sec > 1.5 && ui.rec_peak_rms < 0.002 {
                        div {
                            strong {
                                if is_zh {
                                    "⚠ 当前音量几乎为 0（未检测到人声）：请确认麦克风未静音，或尝试切换到其他输入设备。"
                                } else {
                                    "⚠ Almost no input signal detected: check if your mic is muted or select another input device."
                                }
                            }
                        }
                    }
                }
            } else if let Some(text) = feedback_text {
                div { class: "{feedback_class}", role: "{feedback_role}",
                    strong { "{text}" }
                    if show_confirm_actions {
                        div { class: "rec-actions",
                            button {
                                class: if is_captured_ready && !ui.is_playing { "primary" } else { "" },
                                onclick: move |_| {
                                    let playing = ctrl.read().is_playing_audio();
                                    if playing {
                                        ctrl.write().stop_audio();
                                    } else {
                                        match ctrl.write().play_selection_preview() {
                                            Ok(()) => status_msg.set(if is_zh {
                                                "正在试听当前选段…（按空格或点停止可结束）".into()
                                            } else {
                                                "Playing selected audio… (Space or Stop to finish)".into()
                                            }),
                                            Err(e) => status_msg.set(format!("{e}")),
                                        }
                                    }
                                },
                                "{play_btn_label}"
                            }
                            button {
                                onclick: move |_| {
                                    let res = ctrl.write().start_recording();
                                    match res {
                                        Ok(()) => {
                                            let dev = ctrl.read().recording_device_name();
                                            status_msg.set(if is_zh {
                                                format!("正在通过「{dev}」重新录音… 请至少唱满 5 秒")
                                            } else {
                                                format!("Re-recording from '{dev}'... sing for at least 5s")
                                            });
                                        }
                                        Err(e) => status_msg.set(if is_zh {
                                            format!("无法开始录音：{e}")
                                        } else {
                                            format!("Could not start recording: {e}")
                                        }),
                                    }
                                },
                                "{retake_label}"
                            }
                            if is_captured_ready {
                                button {
                                    class: "primary",
                                    disabled: ui.active_job.is_some(),
                                    onclick: move |_| {
                                        ctrl.write().stop_audio();
                                        let t = save_title_input.read().clone();
                                        match ctrl.write().start_analyze_async(Some(&t)) {
                                            Ok(()) => status_msg.set(if is_zh {
                                                "正在后台生成乐谱…".into()
                                            } else {
                                                "Generating score in background…".into()
                                            }),
                                            Err(e) => status_msg.set(format!("{e}")),
                                        }
                                    },
                                    "{cat.generate_score}"
                                }
                            }
                            if ui.is_playing {
                                span { class: "muted", "{ui.playhead_sec:.1}s / {ui.trim_e:.1}s" }
                            }
                        }
                    }
                }
            }

            div { class: "wave-label",
                span { "{wave_heading}" }
                if ui.is_recording {
                    span { "{captured_frames_label}" }
                }
            }
            div {
                class: "wave-strip",
                aria_label: "Waveform Selection",
                onclick: move |ev| {
                    if !is_recording {
                        let ratio = (ev.element_coordinates().x / 900.0).clamp(0.0, 1.0);
                        ctrl.write().apply_wave_click_trim(ratio);
                    }
                },
                if !ui.is_recording && ui.total_dur_sec > 0.0 {
                    {
                        let left_pct = (ui.trim_s / ui.total_dur_sec * 100.0).clamp(0.0, 100.0);
                        let width_pct = ((ui.trim_e - ui.trim_s) / ui.total_dur_sec * 100.0).clamp(1.0, 100.0 - left_pct);
                        let play_pct = (ui.playhead_sec / ui.total_dur_sec * 100.0).clamp(0.0, 100.0);
                        rsx! {
                            div {
                                class: "wave-sel",
                                style: format!("left: {left_pct:.1}%; width: {width_pct:.1}%;"),
                            }
                            if ui.is_playing {
                                div {
                                    class: "wave-playhead",
                                    style: format!("left: {play_pct:.2}%;"),
                                }
                            }
                        }
                    }
                }
                if wave_bars.is_empty() {
                    div { class: "wave-empty",
                        if ui.is_recording {
                            if is_zh { "正在等待麦克风输入信号…" } else { "Waiting for microphone signal…" }
                        } else if is_zh {
                            "点击「开始录音」或「导入音频」以查看波形"
                        } else {
                            "Click Start Recording or Import Audio to see waveform"
                        }
                    }
                } else {
                    for (lo, hi) in wave_bars.iter().take(90) {
                        div {
                            class: if ui.is_recording { "wave-bar live" } else { "wave-bar" },
                            style: format!("height: {:.0}%;", ((hi - lo).clamp(0.02, 2.0) * 60.0).max(6.0))
                        }
                    }
                }
            }
            div { class: "controls",
                button {
                    disabled: !ui.has_audio || ui.is_recording,
                    onclick: move |_| {
                        let playing = ctrl.read().is_playing_audio();
                        if playing {
                            ctrl.write().stop_audio();
                        } else {
                            match ctrl.write().play_selection_preview() {
                                Ok(()) => status_msg.set(if is_zh {
                                    "正在试听当前选段…（按空格或点停止可结束）".into()
                                } else {
                                    "Playing selected audio… (Space or Stop to finish)".into()
                                }),
                                Err(e) => status_msg.set(format!("{e}")),
                            }
                        }
                    },
                    "{play_btn_label}"
                }
                span { class: "muted", "Selection: {ui.trim_s:.1}s - {ui.trim_e:.1}s ({ui.trim_e - ui.trim_s:.1}s)" }
                button { onclick: move |_| ctrl.write().nudge_trim_start(-1.0), "Start -1s" }
                button { onclick: move |_| ctrl.write().nudge_trim_start(-0.1), "-0.1s" }
                button { onclick: move |_| ctrl.write().nudge_trim_start(0.1), "+0.1s" }
                button { onclick: move |_| ctrl.write().nudge_trim_start(1.0), "Start +1s" }
                button { onclick: move |_| ctrl.write().nudge_trim_end(-1.0), "End -1s" }
                button { onclick: move |_| ctrl.write().nudge_trim_end(-0.1), "-0.1s" }
                button { onclick: move |_| ctrl.write().nudge_trim_end(0.1), "+0.1s" }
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
                select {
                    aria_label: "Vocal-to-Melody Sensitivity",
                    value: match ui.transcription_sensitivity {
                        TranscriptionSensitivity::Gentle => "gentle",
                        TranscriptionSensitivity::Balanced => "balanced",
                        TranscriptionSensitivity::Sensitive => "sensitive",
                    },
                    onchange: move |ev| {
                        let next = match ev.value().as_str() {
                            "gentle" => TranscriptionSensitivity::Gentle,
                            "sensitive" => TranscriptionSensitivity::Sensitive,
                            _ => TranscriptionSensitivity::Balanced,
                        };
                        ctrl.write().transcription_sensitivity = next;
                    },
                    option {
                        value: "gentle",
                        selected: ui.transcription_sensitivity == TranscriptionSensitivity::Gentle,
                        if is_zh { "转谱：稳健（降噪）" } else { "Transcribe: Gentle" }
                    }
                    option {
                        value: "balanced",
                        selected: ui.transcription_sensitivity == TranscriptionSensitivity::Balanced,
                        if is_zh { "转谱：标准" } else { "Transcribe: Balanced" }
                    }
                    option {
                        value: "sensitive",
                        selected: ui.transcription_sensitivity == TranscriptionSensitivity::Sensitive,
                        if is_zh { "转谱：灵敏（轻唱）" } else { "Transcribe: Sensitive" }
                    }
                }
                button {
                    class: "primary",
                    disabled: !ui.has_audio || ui.active_job.is_some(),
                    onclick: move |_| {
                        ctrl.write().stop_audio();
                        let t = save_title_input.read().clone();
                        match ctrl.write().start_analyze_async(Some(&t)) {
                            Ok(()) => status_msg.set(if is_zh {
                                "正在后台生成乐谱…".into()
                            } else {
                                "Generating score in background…".into()
                            }),
                            Err(e) => status_msg.set(format!("{e}")),
                        }
                    },
                    "{cat.generate_score}"
                }
            }
        }
    }
}

fn format_recording_feedback(
    feedback: &RecordingFeedback,
    locale: Locale,
) -> (&'static str, &'static str, Option<String>) {
    let is_zh = locale == Locale::Zh;
    match *feedback {
        RecordingFeedback::Idle | RecordingFeedback::Recording => ("rec-banner", "status", None),
        RecordingFeedback::Cancelled => (
            "rec-banner",
            "status",
            Some(if is_zh {
                "已取消本次录音，原有音频未受影响。".to_string()
            } else {
                "Recording cancelled; previous clip preserved.".to_string()
            }),
        ),
        RecordingFeedback::CapturedReady {
            dur_sec,
            peak_rms,
            ref device_name,
        } => {
            let peak = (f64::from(peak_rms) * 100.0).clamp(0.0, 100.0);
            let msg = if is_zh {
                format!("✓ 已成功录入 {dur_sec:.1} 秒（设备：{device_name}，峰值音量 {peak:.0}%）。请先试听确认，满意后再生成乐谱。")
            } else {
                format!("✓ Captured {dur_sec:.1}s from '{device_name}' (peak {peak:.0}%). Listen back to confirm before generating the score.")
            };
            ("rec-banner ok", "status", Some(msg))
        }
        RecordingFeedback::CapturedTooShort {
            dur_sec,
            peak_rms,
            ref device_name,
        } => {
            let peak = (f64::from(peak_rms) * 100.0).clamp(0.0, 100.0);
            let msg = if is_zh {
                format!("⚠ 已录到 {dur_sec:.1} 秒（设备：{device_name}，峰值 {peak:.0}%），但不足最短 5 秒要求，请重新录满 5 秒。")
            } else {
                format!("⚠ Captured {dur_sec:.1}s from '{device_name}' (peak {peak:.0}%), below the 5.0s minimum. Please record at least 5s.")
            };
            ("rec-banner warn", "status", Some(msg))
        }
        RecordingFeedback::CapturedSilent {
            dur_sec,
            ref device_name,
        } => {
            let msg = if is_zh {
                format!("⚠ 已录入 {dur_sec:.1} 秒（设备：{device_name}），但音量几乎为 0。请检查麦克风是否静音、系统麦克风权限，或换一个输入设备重录。")
            } else {
                format!("⚠ Captured {dur_sec:.1}s from '{device_name}', but input is nearly silent. Check mic mute/permission or switch device.")
            };
            ("rec-banner warn", "status", Some(msg))
        }
        RecordingFeedback::CaptureEmpty {
            ref device_name,
            ref stream_error,
        } => {
            let msg = match stream_error {
                Some(err) if is_zh => format!("✕ 未录到任何音频帧（设备：{device_name}）：{err}"),
                Some(err) => format!("✕ No audio frames captured from '{device_name}': {err}"),
                None if is_zh => format!("✕ 未录到任何音频帧（0.0 秒，设备：{device_name}）。请检查 macOS「系统设置 → 隐私与安全性 → 麦克风」权限，或切换输入设备。"),
                None => format!("✕ No audio frames captured (0.0s) from '{device_name}'. Check macOS Microphone permission or switch device."),
            };
            ("rec-banner err", "alert", Some(msg))
        }
        RecordingFeedback::Failed(ref err) => {
            let msg = if is_zh {
                format!("✕ 启动录音失败：{err}")
            } else {
                format!("✕ Failed to start recording: {err}")
            };
            ("rec-banner err", "alert", Some(msg))
        }
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
