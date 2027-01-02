#![forbid(unsafe_code)]
#![expect(
    clippy::cast_precision_loss,
    reason = "waveform bucket indices are bounded by the preview size"
)]

//! Step 1 (`Record / Import`) view with live elapsed timer, RMS level meter, scrolling peak
//! waveform, explicit microphone refresh, and clear post-stop outcome banners.

use std::time::{SystemTime, UNIX_EPOCH};

use dioxus::prelude::*;
use humfolio_core::{Locale, Meter, MAX_CLIP_FRAMES, MIN_CLIP_FRAMES, SAMPLE_RATE};
use humfolio_desktop::{AppController, RecordingFeedback, StepPage};
use humfolio_infer::TranscriptionSensitivity;

use crate::views::{icon, microphone_help, playback, report, UiSnapshot};
use humfolio_audio::AuditionSource;

pub fn render_record_step(
    mut ctrl: Signal<AppController>,
    mut status_msg: Signal<String>,
    ui: &UiSnapshot,
) -> Element {
    let locale = ui.cat.locale;
    let is_zh = locale == Locale::Zh;
    let live = ui.is_recording;
    let ready = !live && ui.has_audio;
    let (meter_label, auto_label) = match locale {
        Locale::Zh => ("拍号", "自动"),
        Locale::En => ("Meter", "Auto"),
        Locale::Es => ("Compás", "Automático"),
        Locale::Ja => ("拍子", "自動"),
        Locale::Ko => ("박자", "자동"),
        Locale::Id => ("Birama", "Otomatis"),
        Locale::Th => ("อัตราจังหวะ", "อัตโนมัติ"),
    };
    let selected_dev = ui.selected_input_device.clone().unwrap_or_default();
    let length = ui.trim_e - ui.trim_s;
    // Use the same frame rounding as analysis for offsets that are fractional seconds.
    let selected_frames =
        (ui.trim_e * SAMPLE_RATE as f64).round() - (ui.trim_s * SAMPLE_RATE as f64).round();
    let valid = (MIN_CLIP_FRAMES as f64..=MAX_CLIP_FRAMES as f64).contains(&selected_frames);
    let count_in = ctrl.read().count_in_remaining_sec();
    let wave = if live {
        &ui.rec_live_peaks
    } else {
        &ui.waveform_peaks
    };
    let total = ui.total_dur_sec.max(0.01);
    let missing = ui.rec_wall_sec > 1.5 && (ui.rec_sec == 0.0 || ui.rec_peak_rms == 0.0);
    let quiet = matches!(ui.rec_feedback, RecordingFeedback::CapturedSilent { .. });
    // Show quiet input on a logarithmic scale from -80 dBFS to full scale.
    let level = (100. + 25. * ui.rec_rms.max(0.0001).log10()).clamp(0., 100.);
    let remaining = (5. - ui.rec_sec).max(0.);
    let can_resume = ui.has_vocal_clip;
    let arranged = ui.active_melody_id.is_some();
    let analyze = move |_| {
        ctrl.write().stop_audio();
        let title = if is_zh { "我的哼唱" } else { "My melody" };
        report(
            status_msg,
            ctrl.write().start_analyze_async(Some(title)),
            locale,
        );
    };
    rsx! {
        section { class: "capture",
            if ready {
                h1 { if is_zh {"听听你的哼唱"} else {"Listen to your take"} }
                p { class: "subtitle", "{ui.waveform_source_label}" }
            } else if live {
                h1 { class: "timer", span { class: "rec-dot" } "{ui.rec_sec:.1} s" }
                p { class: "subtitle",
                    if ui.rec_stream_lost {
                        if is_zh {"麦克风已断开，请检查设备。"} else {"Microphone disconnected."}
                        if let Some(ref error) = ui.rec_stream_error { " {error}" }
                    } else if missing {
                        {microphone_help(locale)}
                    } else if count_in > 0. {
                        if is_zh {"预备拍，{count_in:.1} 秒后开始"} else {"Count-in · start in {count_in:.1} s"}
                    } else if ui.rec_wall_sec > 1.5 && ui.rec_peak_rms < 0.003 {
                        if is_zh {"声音很轻，请靠近麦克风。"} else {"Input is very quiet. Move closer to the microphone."}
                    } else if remaining > 0. {
                        if is_zh {"再哼 {remaining:.1} 秒就可以生成旋律"} else {"Hum for {remaining:.1} more seconds"}
                    } else if is_zh {"唱完后，点击结束录音"} else {"Stop when you’re done"}
                }
            } else {
                h1 { if is_zh {"哼一段旋律"} else {"Hum a melody"} }
                p { class: "subtitle", if is_zh {"随意哼唱 5 秒到 2 分钟，录好后可以先听一遍。"} else {"Record 5 seconds to 2 minutes. Listen back before creating your melody."} }
            }
            if live || ready {
                div { class: "wave-strip",
                    for (i, (low, high)) in wave.iter().enumerate() {
                        {
                            let pos = total * i as f64 / wave.len() as f64;
                            let height = ((high-low) * 85.).clamp(4.,100.);
                            rsx! {
                                span {
                                    class: if live {"wave-bar live"} else if pos < ui.trim_s || pos > ui.trim_e {"wave-bar outside"} else if ui.is_playing && pos <= ui.playhead_sec {"wave-bar played"} else {"wave-bar"},
                                    style: "height:{height}%"
                                }
                            }
                        }
                    }
                    if ready && ui.is_playing { span { class: "wave-playhead", style: format!("left:{}%",100.*ui.playhead_sec/total) } }
                }
                if live {
                    div { class: "center muted", "{ui.rec_device_name}"
                        div { class: "meter", span { style: "width:{level}%" } }
                    }
                    div { class: "center actions",
                        button { class: "danger large",
                            onclick: move |_| report(status_msg, ctrl.write().stop_recording_async(), locale),
                            {icon("stop")} if is_zh {"结束录音"} else {"Stop recording"}
                        }
                        button { class: "plain", onclick: move |_| ctrl.write().cancel_recording(),
                            if is_zh {"取消"} else {"Cancel"}
                        }
                    }
                } else {
                    div { class: "center",
                        {playback(ctrl,status_msg,ui,AuditionSource::VocalRaw,if is_zh {"试听哼唱"} else {"Play take"})}
                        span { class: "muted", "{length:.1} s" }
                        button { class: "plain", onclick: move |_| report(status_msg,ctrl.write().start_recording(),locale),
                            {icon("redo")} if is_zh {"重录"} else {"Retake"}
                        }
                    }
                    if !valid || quiet {
                        p { class: "warn-bar",
                            if !valid {
                                if total < 5.0 && is_zh {"这段录音可以回听。请录满 5 秒再生成旋律。"} else if is_zh {"请选择 5 到 120 秒的片段。"} else {"Select 5 to 120 seconds."}
                            } else if is_zh {"录音声音很轻，建议先试听或重录。"} else {"This recording is very quiet. Play it back or try again."}
                        }
                    }
                    div { class: "center actions",
                        if can_resume {
                            button { class: "primary large",
                                onclick: move |_| crate::views::go(ctrl,status_msg,if arranged {StepPage::Arrange} else {StepPage::Edit}),
                                if arranged { if is_zh {"继续编曲"} else {"Resume arrangement"} }
                                else if is_zh {"继续调整主旋律"} else {"Resume melody"}
                                {icon("next")}
                            }
                        } else {
                            button { class: "primary large", disabled: !valid || ui.active_job.is_some(), onclick: analyze,
                                if is_zh {"生成主旋律"} else {"Create melody"}
                                {icon("next")}
                            }
                        }
                    }
                }
            } else {
                button { class: "record-trigger", onclick: move |_| report(status_msg,ctrl.write().start_recording(),locale),
                    span { class: "sound-mark", aria_hidden: "true",
                        for h in [6,12,24,15,35,55,31,18,43,75,104,66,40,61,32,19,12] {
                            i { style: "height:{h}px" }
                        }
                    }
                    span { class: "mic", {icon("mic")} }
                    span { class: "sound-mark reverse", aria_hidden: "true",
                        for h in [6,12,22,33,18,34,47,24,52,88,60,99,65,35,52,20,10] {
                            i { style: "height:{h}px" }
                        }
                    }
                    strong { if is_zh {"开始录音"} else {"Start recording"} }
                }
            }
            if !live {
                div { class: "center alternatives",
                    button { class: "plain", title: "WAV · MP3 · M4A",
                        onclick: move |_| {
                            if let Some(path) = crate::platform_io::pick_audio_file() {
                                report(status_msg,ctrl.write().start_import_async(&path),locale);
                            } else if cfg!(target_os = "ios") {
                                status_msg.set(if is_zh {
                                    "请先将 WAV/MP3/M4A 放入「文件 → Humfolio」目录，或直接点击「开始录音」/「体验示例」".into()
                                } else {
                                    "Add a WAV/MP3/M4A to Files → Humfolio, or tap Start recording / Try a demo".into()
                                });
                            }
                        },
                        {icon("upload")} if is_zh {"导入音频"} else {"Import audio"}
                    }
                    if !ready {
                        button { class: "plain", onclick: move |_| report(status_msg,ctrl.write().start_demo_async(),locale),
                            {icon("music")} if is_zh {"体验示例"} else {"Try a demo"}
                        }
                    }
                }
                div { class: "panel settings-card",
                    div { class: "row-between",
                        span { class: "section-title",
                            if ready {
                                if is_zh {"裁剪与录音设置"} else {"Trim and settings"}
                            } else if is_zh {"录音设置"} else {"Recording settings"}
                        }
                    }
                    if ready {
                        for start in [true, false] {
                            {
                                let value = if start {ui.trim_s} else {ui.trim_e};
                                rsx! {
                                    label { class: "trim",
                                        if start { if is_zh {"起点"} else {"Start"} } else if is_zh {"终点"} else {"End"}
                                        input { r#type: "range", min: "0", max: "{total}", step: "0.1", value: "{value}",
                                            oninput: move |ev| {
                                                if let Ok(v) = ev.value().parse::<f64>() {
                                                    let mut c=ctrl.write();
                                                    c.stop_audio();
                                                    if start {let delta=v-c.trim_start_sec; c.nudge_trim_start(delta);}
                                                    else {let delta=v-c.trim_end_sec; c.nudge_trim_end(delta);}
                                                }
                                            }
                                        }
                                        "{value:.1} s"
                                    }
                                }
                            }
                        }
                        if selected_frames > MAX_CLIP_FRAMES as f64 {
                            button { onclick: move |_| ctrl.write().clamp_selection_to_120s(), if is_zh {"从起点保留 120 秒"} else {"Keep first 120 seconds"} }
                        }
                    }
                    div { class: "controls",
                        select { aria_label: "Microphone", value: "{selected_dev}",
                            onchange: move |ev| { let val=ev.value(); ctrl.write().selected_input_device=(!val.is_empty()).then_some(val); },
                            option { value: "", if is_zh {"默认麦克风"} else {"Default microphone"} }
                            for dev in ui.input_devices.iter() { option { value: "{dev.name}", selected: dev.name==selected_dev, "{dev.name}" } }
                        }
                        button { onclick: move |_| report(status_msg,ctrl.write().refresh_input_devices(),locale),
                            if is_zh {"刷新设备"} else {"Refresh"}
                        }
                        button { aria_pressed: ui.preroll_enabled,
                            onclick: move |_| {let mut c=ctrl.write();c.preroll_enabled = !c.preroll_enabled;},
                            if is_zh {"预备拍"} else {"Count in"}
                            if ui.preroll_enabled {" ✓"}
                        }
                    }
                    div { class: "controls",
                        button { onclick: move |_| { ctrl.write().tap_tempo(now_millis()); },
                            if ui.tempo_tapped || ui.preroll_enabled {
                                if is_zh {"点按测速 · {ui.bpm} BPM"} else {"Tap · {ui.bpm} BPM"}
                            } else if is_zh {"自动测速 · 点按 4 次指定"} else {"Auto tempo · Tap 4 times to set"}
                        }
                        if ui.tempo_tapped && !ui.preroll_enabled {
                            button { class: "plain", onclick: move |_| ctrl.write().tap_timestamps_ms.clear(),
                                if is_zh {"恢复自动"} else {"Use auto tempo"}
                            }
                        }
                        select {
                            aria_label: meter_label,
                            disabled: live,
                            value: match ui.recording_meter {
                                None => "auto",
                                Some(Meter::ThreeFour) => "3/4",
                                Some(Meter::FourFour) => "4/4",
                            },
                            onchange: move |ev| {
                                ctrl.write().selected_meter = match ev.value().as_str() {
                                    "3/4" => Some(Meter::ThreeFour),
                                    "4/4" => Some(Meter::FourFour),
                                    _ => None,
                                };
                            },
                            if !ui.preroll_enabled {
                                option { value: "auto", selected: ui.recording_meter.is_none(), "{meter_label} · {auto_label}" }
                            }
                            option { value: "3/4", selected: ui.recording_meter == Some(Meter::ThreeFour), "{meter_label} · 3/4" }
                            option { value: "4/4", selected: ui.recording_meter == Some(Meter::FourFour), "{meter_label} · 4/4" }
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

                    }
                    if can_resume {
                        div { class:"center", button { disabled: !valid, onclick: analyze,
                            if is_zh {"用当前选段重新生成主旋律"} else {"Create a new melody from selection"}
                        } }
                    }
                }
                if !ready {
                    p { class: "privacy", {icon("lock")} if is_zh {"录音仅在本机处理"} else {"Your audio stays on this device"} }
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
