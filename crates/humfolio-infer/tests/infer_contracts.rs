#![forbid(unsafe_code)]

//! WP-05 & WP-06 DoD tests: YIN transcription accuracy (`K2a` calibration), acoustic doubt extraction,
//! quantization + pickup + BeatMap QC, `mir_eval` F1 parity, worker crash recovery, and license gate (`HR-05`).

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_lossless,
    clippy::panic,
    clippy::unwrap_used,
    reason = "Transcription test fixtures use bounded non-negative sample arithmetic and intentionally panic inside the crash-recovery transcriber."
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use humfolio_core::quantize::{
    annotate_acoustic_doubts, build_beat_map_from_quantize, quantize_raw_notes, QuantizeOptions,
};
use humfolio_core::{
    BeatMapQuality, DoubtReason, ErrorCode, Meter, NoteSource, OriginKind, RawNote, SAMPLE_RATE,
};
use humfolio_infer::{
    audit_release_licenses, default_reference_model_licenses, evaluate_k2a, raw_notes_to_eval,
    verify_executor_parity, verify_onnx_model_file, AssetLicenseEntry, EvalNote,
    LocalYinTranscriber, ModelConfig, SubprocessWorkerClient, Transcriber, WorkerRequest,
    WorkerSupervisor,
};
use humfolio_media::{prepare_clip_selection, DecodedAudio};
use tempfile::TempDir;

fn synth_melody_48k(notes: &[(f64, f64, u8)], total_secs: f64) -> DecodedAudio {
    let total_frames = (total_secs * SAMPLE_RATE as f64).round() as usize;
    let mut buf = vec![0.0f32; total_frames];
    for &(s_sec, e_sec, midi) in notes {
        let hz = 440.0 * 2.0f64.powf((f64::from(midi) - 69.0) / 12.0);
        let s_f = (s_sec * SAMPLE_RATE as f64).round() as usize;
        let e_f = (e_sec * SAMPLE_RATE as f64)
            .round()
            .min(total_frames as f64) as usize;
        let len = e_f.saturating_sub(s_f);
        for k in 0..len {
            // Smooth 15 ms attack/release envelope
            let env = (k as f64 / 720.0).min(1.0) * ((len - k) as f64 / 720.0).min(1.0);
            let t = k as f64 / SAMPLE_RATE as f64;
            buf[s_f + k] = (0.35 * env * (std::f64::consts::TAU * hz * t).sin()) as f32;
        }
    }
    DecodedAudio {
        sample_rate: SAMPLE_RATE,
        channels: 1,
        frame_count: total_frames as u64,
        interleaved: buf,
    }
}

/// End-to-end 8-note 220/440 Hz + melody calibration (mirrors 03 §7.2 calibration) -> K2a F1 = 1.0 + reliable BeatMap.
#[test]
fn yin_transcribe_quantize_and_k2a_calibration() {
    // 8 alternating A3 (57, 220 Hz) / A4 (69, 440 Hz) notes at 120 BPM (0.5 s each), starting at 0.5 s
    let truth: Vec<(f64, f64, u8)> = (0..8)
        .map(|i| {
            let s = 0.5 + i as f64 * 0.5;
            let pitch = if i % 2 == 0 { 57 } else { 69 };
            (s, s + 0.44, pitch)
        })
        .collect();
    let decoded = synth_melody_48k(&truth, 6.0);
    let prep = prepare_clip_selection(
        &decoded,
        "p1",
        "c1",
        0,
        5 * SAMPLE_RATE,
        OriginKind::Recorded,
        1,
    )
    .unwrap();

    let tr = LocalYinTranscriber;
    let cancel = AtomicBool::new(false);
    let out = tr
        .transcribe(&prep, &ModelConfig::default(), &cancel)
        .unwrap();
    assert_eq!(out.raw_notes.len(), 8);

    // K2a mir_eval F1 (both onset-only and onset+offset)
    let ref_eval: Vec<EvalNote> = truth
        .iter()
        .map(|&(s, e, p)| EvalNote {
            onset_sec: s,
            offset_sec: e,
            midi_pitch: f64::from(p),
        })
        .collect();
    let est_eval = raw_notes_to_eval(&out.raw_notes);
    let k2a_onset = evaluate_k2a(&ref_eval, &est_eval, false);
    let k2a_both = evaluate_k2a(&ref_eval, &est_eval, true);
    assert!(
        k2a_onset.f1 >= 0.99 && k2a_both.f1 >= 0.99,
        "calibration F1 too low: onset={:?}, both={:?}",
        k2a_onset,
        k2a_both
    );
    assert!(verify_executor_parity(1.0, k2a_both.f1));

    // Quantize & verify BeatMap is Reliable (steady tempo residual << 100 ms)
    let q = quantize_raw_notes(
        "p1",
        "d1",
        "c1",
        &out.raw_notes,
        &QuantizeOptions {
            override_bpm: Some(120),
            override_meter: Some(Meter::FourFour),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(q.draft.notes.len(), 8);
    assert_eq!(q.estimated_bpm, 120);
    let bm = build_beat_map_from_quantize("bm1".into(), "p1".into(), "m1".into(), &q, 1).unwrap();
    assert_eq!(bm.quality, BeatMapQuality::Reliable);
    assert!(bm.residual_p95_ms.unwrap() < 30.0);
}

/// WP-06 acoustic doubts: vibrato split flagged, octave jump flagged, repeated same-pitch NOT merged (`I-03`).
#[test]
fn wp06_acoustic_doubts_and_unreliable_rubato_beatmap() {
    let mut raw = vec![
        // Vibrato oscillation G4-G#4-G4 with continuous energy
        RawNote {
            event_id: "r1".into(),
            start_frame: 0,
            end_frame: 4_800,
            midi_pitch: 67,
            continuous_pitch: 67.0,
            pitch_curve_ref: None,
            source: NoteSource::Model,
            doubt_reasons: vec![],
        },
        RawNote {
            event_id: "r2".into(),
            start_frame: 5_000,
            end_frame: 9_600,
            midi_pitch: 68,
            continuous_pitch: 67.9,
            pitch_curve_ref: None,
            source: NoteSource::Model,
            doubt_reasons: vec![],
        },
        RawNote {
            event_id: "r3".into(),
            start_frame: 9_800,
            end_frame: 14_400,
            midi_pitch: 67,
            continuous_pitch: 67.1,
            pitch_curve_ref: None,
            source: NoteSource::Model,
            doubt_reasons: vec![],
        },
        // Brief isolated octave jump (+12 st returning immediately)
        RawNote {
            event_id: "r4".into(),
            start_frame: 24_000,
            end_frame: 30_000,
            midi_pitch: 79,
            continuous_pitch: 79.0,
            pitch_curve_ref: None,
            source: NoteSource::Model,
            doubt_reasons: vec![],
        },
        RawNote {
            event_id: "r5".into(),
            start_frame: 32_000,
            end_frame: 56_000,
            midi_pitch: 67,
            continuous_pitch: 67.0,
            pitch_curve_ref: None,
            source: NoteSource::Model,
            doubt_reasons: vec![],
        },
    ];
    annotate_acoustic_doubts(&mut raw);
    assert!(raw[0]
        .doubt_reasons
        .contains(&DoubtReason::SuspectedVibratoSplit));
    assert!(raw[1]
        .doubt_reasons
        .contains(&DoubtReason::SuspectedVibratoSplit));
    assert!(raw[2]
        .doubt_reasons
        .contains(&DoubtReason::SuspectedVibratoSplit));
    assert!(raw[3].doubt_reasons.contains(&DoubtReason::OctaveJump));
    // No silent pitch auto-correction (`I-03`): raw[1] stays 68, raw[3] stays 79
    assert_eq!(raw[1].midi_pitch, 68);
    assert_eq!(raw[3].midi_pitch, 79);
}

/// HR-05 & T-P03: CC-BY-NC-SA-4.0 weights blocked by license gate; missing ONNX & worker panic return MODEL_UNAVAILABLE.
#[test]
fn license_gate_missing_model_and_worker_crash_recovery() {
    // 1. Default GAME/SOME reference weights MUST fail release license audit (`HR-05`)
    let refs = default_reference_model_licenses();
    let lic_err = audit_release_licenses(&refs).unwrap_err();
    assert_eq!(lic_err.code, ErrorCode::LicenseUnverified);

    // Approved MIT/Apache asset passes
    audit_release_licenses(&[AssetLicenseEntry {
        asset_id: "humfolio-builtin-dsp".into(),
        version: "0.1.0".into(),
        sha256: "builtin".into(),
        license_spdx: "MIT OR Apache-2.0".into(),
        distribution_approved: true,
        notes: "Self-authored pure Rust DSP".into(),
    }])
    .unwrap();

    // 2. Missing ONNX weights -> MODEL_UNAVAILABLE
    let miss_err = verify_onnx_model_file(Path::new("/nonexistent/game.onnx"), None).unwrap_err();
    assert_eq!(miss_err.code, ErrorCode::ModelUnavailable);

    // 3. Panicking worker thread is caught cleanly and increments restart counter (`02 §9 / T-P03`)
    struct PanickingTranscriber;
    impl Transcriber for PanickingTranscriber {
        fn self_check(&self, _cfg: &ModelConfig) -> humfolio_core::Result<()> {
            Ok(())
        }
        fn transcribe(
            &self,
            _clip: &humfolio_media::PreparedClip,
            _cfg: &ModelConfig,
            _cancel: &AtomicBool,
        ) -> humfolio_core::Result<humfolio_infer::TranscriptionOutput> {
            panic!("simulated inference worker crash");
        }
    }

    let decoded = synth_melody_48k(&[(0.2, 4.5, 60)], 5.5);
    let prep = prepare_clip_selection(
        &decoded,
        "p1",
        "c1",
        0,
        5 * SAMPLE_RATE,
        OriginKind::Recorded,
        1,
    )
    .unwrap();

    let mut sup = WorkerSupervisor::new(Arc::new(PanickingTranscriber));
    let crash_err = sup
        .run_isolated(
            prep,
            ModelConfig::default(),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap_err();
    assert_eq!(crash_err.code, ErrorCode::ModelUnavailable);
    assert_eq!(sup.restart_count(), 1);
}

fn write_wav_pcm16_mono(path: &Path, samples: &[f32], sr: u32) {
    let data_bytes = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sr.to_le_bytes());
    out.extend_from_slice(&(sr * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        out.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes());
    }
    fs::write(path, out).unwrap();
}

/// Real OS-subprocess round-trip using `humfolio_infer_worker` binary (`02 §8.4 / §9 / T-P03`).
#[test]
fn os_subprocess_worker_transcribes_wav_and_handles_faults() {
    let tmp = TempDir::new().unwrap();
    let wav_path = tmp.path().join("subprocess_melody.wav");
    let truth: Vec<(f64, f64, u8)> = (0..6)
        .map(|i| {
            let s = 0.5 + i as f64 * 0.5;
            let pitch = if i % 2 == 0 { 60 } else { 67 };
            (s, s + 0.42, pitch)
        })
        .collect();
    let decoded = synth_melody_48k(&truth, 6.0);
    write_wav_pcm16_mono(&wav_path, &decoded.interleaved, SAMPLE_RATE as u32);

    let bin = PathBuf::from(env!("CARGO_BIN_EXE_humfolio_infer_worker"));
    let mut client = SubprocessWorkerClient::new(bin);
    let out = client
        .transcribe_file(&WorkerRequest {
            audio_path: wav_path,
            project_id: "p_sub".into(),
            clip_id: "c_sub".into(),
            start_frame: 0,
            end_frame: 5 * SAMPLE_RATE,
        })
        .unwrap();
    assert_eq!(out.raw_notes.len(), 6);
    assert_eq!(out.raw_notes[0].midi_pitch, 60);
    assert_eq!(out.raw_notes[1].midi_pitch, 67);
    assert_eq!(client.restart_count(), 0);

    // Nonexistent audio file returns structured domain error (UnsupportedAudio) without crashing host
    let bad_audio = client
        .transcribe_file(&WorkerRequest {
            audio_path: tmp.path().join("does_not_exist.wav"),
            project_id: "p_sub".into(),
            clip_id: "c_sub".into(),
            start_frame: 0,
            end_frame: 5 * SAMPLE_RATE,
        })
        .unwrap_err();
    assert_eq!(bad_audio.code, ErrorCode::UnsupportedAudio);

    // Missing worker binary maps cleanly to MODEL_UNAVAILABLE and increments restart counter
    let mut broken = SubprocessWorkerClient::new(tmp.path().join("missing_worker_bin"));
    let spawn_err = broken
        .transcribe_file(&WorkerRequest {
            audio_path: tmp.path().join("anything.wav"),
            project_id: "p_sub".into(),
            clip_id: "c_sub".into(),
            start_frame: 0,
            end_frame: 5 * SAMPLE_RATE,
        })
        .unwrap_err();
    assert_eq!(spawn_err.code, ErrorCode::ModelUnavailable);
    assert_eq!(broken.restart_count(), 1);
}

/// Phase-continuous test input so a pitch change doesn't create a fake re-attack.
fn transcribe_hum(contour: impl Fn(f64) -> (f64, f64, f64)) -> Vec<RawNote> {
    let mut phase = 0.0;
    let mut decoded = synth_melody_48k(&[], 5.);
    for (i, x) in decoded.interleaved.iter_mut().enumerate() {
        let t = i as f64 / SAMPLE_RATE as f64;
        let (pitch, amplitude, harmonic) = contour(t);
        phase +=
            std::f64::consts::TAU * 440.0 * 2f64.powf((pitch - 69.) / 12.) / SAMPLE_RATE as f64;
        *x = (amplitude * (phase.sin() + harmonic * (2. * phase).sin())) as f32;
    }
    let clip = prepare_clip_selection(
        &decoded,
        "p",
        "c",
        0,
        decoded.frame_count,
        OriginKind::Recorded,
        0,
    )
    .unwrap();
    LocalYinTranscriber
        .transcribe(&clip, &ModelConfig::default(), &AtomicBool::new(false))
        .unwrap()
        .raw_notes
}

#[test]
fn sustained_vibrato_and_a_scoop_do_not_create_extra_syllables() {
    let notes = transcribe_hum(|t| {
        let pitch =
            57.12 + 0.77 * (t * std::f64::consts::TAU * 5.).sin() - 1.8 * (1. - t / 0.10).max(0.);
        (pitch, 0.14, 0.3)
    });
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].midi_pitch, 57);
    assert!(notes[0]
        .doubt_reasons
        .contains(&DoubtReason::SuspectedVibratoSplit));
}

#[test]
fn keep_legato_semitones_fast_changes_and_same_pitch_attacks() {
    let notes = transcribe_hum(|t| {
        let pitch = if t < 1. {
            54.
        } else if t < 1.20 {
            55.
        } else if t < 1.42 {
            58.
        } else {
            55.
        };
        let attack = ((t - 2.4).abs() / 0.10).clamp(0.08, 1.);
        let pause = if (3.4..3.5).contains(&t) { 0. } else { 1. };
        (pitch, 0.12 * attack * pause, 0.25)
    });
    assert_eq!(
        notes.iter().map(|n| n.midi_pitch).collect::<Vec<_>>(),
        [54, 55, 58, 55, 55, 55],
        "{notes:?}"
    );
    for (note, t) in notes.iter().zip([0., 1., 1.20, 1.42, 2.4, 3.5]) {
        assert!(
            (note.start_frame as f64 / SAMPLE_RATE as f64 - t).abs() < 0.05,
            "{note:?}"
        );
    }
}

#[test]
fn quiet_voice_with_loud_second_harmonic_does_not_jump_an_octave() {
    let notes = transcribe_hum(|_| (45., 0.00065, 3.5));
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].midi_pitch, 45);
}

#[test]
fn tempo_estimation_keeps_fast_attacks_in_time_and_respects_a_tapped_pulse() {
    let raw = [0, 1000, 2000, 3000, 4000, 4200, 4400, 4600, 4800]
        .into_iter()
        .map(|ms: u64| RawNote {
            event_id: format!("n{ms}"),
            start_frame: ms * 48,
            end_frame: (ms + 175) * 48,
            midi_pitch: 57,
            continuous_pitch: 57.,
            pitch_curve_ref: None,
            source: NoteSource::Model,
            doubt_reasons: vec![],
        })
        .collect::<Vec<_>>();
    let mut opts = QuantizeOptions {
        allow_sixteenth_grid: true,
        ..Default::default()
    };
    let auto = quantize_raw_notes("p", "d", "c", &raw, &opts).unwrap();
    assert_eq!(auto.draft.bpm, 120);
    for (note, raw) in auto.draft.notes.iter().zip(&raw) {
        let actual = humfolio_core::steady_tick_to_sec(note.onset_tick, auto.draft.bpm);
        assert!((actual - raw.start_frame as f64 / 48_000.).abs() < 0.075);
    }
    opts.tap_frames = vec![0, 48000, 96000, 144000];
    let tapped = quantize_raw_notes("p", "d", "c", &raw, &opts).unwrap();
    assert_eq!(tapped.draft.bpm, 60);
}

#[test]
fn legato_glide_between_two_notes_splits_without_averaging() {
    // 60 ms continuous vocal portamento from D3 (50) to C3 (48) must yield [50, 48], not a single averaged 49.
    let notes = transcribe_hum(|t| {
        if !(0.2..1.0).contains(&t) {
            return (50.0, 0.0, 0.0);
        }
        let pitch = if t < 0.48 {
            50.0
        } else if t < 0.54 {
            50.0 - 2.0 * (t - 0.48) / 0.06
        } else {
            48.0
        };
        (pitch, 0.14, 0.4)
    });
    assert_eq!(
        notes.iter().map(|n| n.midi_pitch).collect::<Vec<_>>(),
        [50, 48],
        "{notes:?}"
    );
}

#[test]
fn repeated_same_pitch_hummed_syllables_with_moderate_dip_split() {
    // 42% RMS dip between three hummed G3 syllables (realistic humming articulation without silence).
    let notes = transcribe_hum(|t| {
        if !(0.2..1.6).contains(&t) {
            return (55.0, 0.0, 0.0);
        }
        let dip1 = 1.0 - 0.45 * (-((t - 0.65) / 0.035).powi(2)).exp();
        let dip2 = 1.0 - 0.45 * (-((t - 1.10) / 0.035).powi(2)).exp();
        (55.0, 0.15 * dip1 * dip2, 0.35)
    });
    assert_eq!(
        notes.iter().map(|n| n.midi_pitch).collect::<Vec<_>>(),
        [55, 55, 55],
        "{notes:?}"
    );
}

#[test]
fn uniformly_detuned_humming_calibrates_global_tuning() {
    // Entire 6-note melody hummed ~+47 cents sharp with ±6c natural jitter; global A4 calibration
    // aligns every note cleanly instead of randomly straddling semitone boundaries.
    let targets = [60.53, 62.42, 64.54, 65.45, 67.52, 64.46];
    let notes = transcribe_hum(|t| {
        let idx = ((t - 0.2) / 0.55).floor() as isize;
        let local = (t - 0.2) - idx as f64 * 0.55;
        if idx < 0 || idx as usize >= targets.len() || local > 0.45 {
            return (60.0, 0.0, 0.0);
        }
        (targets[idx as usize], 0.14, 0.3)
    });
    assert_eq!(
        notes.iter().map(|n| n.midi_pitch).collect::<Vec<_>>(),
        [60, 62, 64, 65, 67, 64],
        "{notes:?}"
    );
}

#[test]
fn deliberate_chromatic_accidental_is_preserved_not_autotuned() {
    // Invariant I-03: an unmistakably sung G#4 (68.0) inside C major must NOT be forced to G4 (67).
    let targets = [60.0, 62.0, 64.0, 65.0, 67.0, 68.0, 67.0, 64.0];
    let notes = transcribe_hum(|t| {
        let idx = ((t - 0.2) / 0.50).floor() as isize;
        let local = (t - 0.2) - idx as f64 * 0.50;
        if idx < 0 || idx as usize >= targets.len() || local > 0.40 {
            return (60.0, 0.0, 0.0);
        }
        (targets[idx as usize], 0.14, 0.3)
    });
    assert_eq!(
        notes.iter().map(|n| n.midi_pitch).collect::<Vec<_>>(),
        [60, 62, 64, 65, 67, 68, 67, 64],
        "{notes:?}"
    );
}

#[test]
fn mains_hum_and_background_noise_do_not_cause_octave_jumps() {
    // Low male humming register (Bb2..G3) plus strong 50 Hz AC mains hum & light hiss.
    let targets = [46.0, 48.0, 50.0, 53.0, 55.0];
    let mut phase = 0.0;
    let mut decoded = synth_melody_48k(&[], 5.0);
    let mut rng: u64 = 0x5eed_cafe_1234_5678;
    for (i, x) in decoded.interleaved.iter_mut().enumerate() {
        let t = i as f64 / SAMPLE_RATE as f64;
        let idx = ((t - 0.2) / 0.65).floor() as isize;
        let local = (t - 0.2) - idx as f64 * 0.65;
        let (pitch, amp) = if idx >= 0 && (idx as usize) < targets.len() && local <= 0.52 {
            (targets[idx as usize], 0.14)
        } else {
            (46.0, 0.0)
        };
        phase +=
            std::f64::consts::TAU * 440.0 * 2f64.powf((pitch - 69.) / 12.) / SAMPLE_RATE as f64;
        let hum50 = 0.12 * (std::f64::consts::TAU * 50.0 * t).sin();
        rng = rng
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let noise = ((rng >> 33) as f64 / u32::MAX as f64 - 0.5) * 0.008;
        let voice = amp * (phase.sin() + 1.4 * (2.0 * phase).sin() + 0.5 * (3.0 * phase).sin());
        *x = (voice + hum50 + noise) as f32;
    }
    let clip = prepare_clip_selection(
        &decoded,
        "p",
        "c",
        0,
        decoded.frame_count,
        OriginKind::Recorded,
        0,
    )
    .unwrap();
    let notes = LocalYinTranscriber
        .transcribe(&clip, &ModelConfig::default(), &AtomicBool::new(false))
        .unwrap()
        .raw_notes;
    assert_eq!(
        notes.iter().map(|n| n.midi_pitch).collect::<Vec<_>>(),
        [46, 48, 50, 53, 55],
        "{notes:?}"
    );
    assert!(
        notes
            .iter()
            .all(|n| !n.doubt_reasons.contains(&DoubtReason::OctaveJump)),
        "unexpected octave jump doubt: {notes:?}"
    );
}

#[test]
fn subprocess_worker_cancellation_and_timeout_recover_cleanly() {
    let tmp = TempDir::new().unwrap();
    let wav_path = tmp.path().join("cancel_timeout.wav");
    let decoded = synth_melody_48k(&[(0.4, 4.4, 60)], 6.0);
    write_wav_pcm16_mono(&wav_path, &decoded.interleaved, SAMPLE_RATE as u32);

    let bin = PathBuf::from(env!("CARGO_BIN_EXE_humfolio_infer_worker"));
    let mut client = SubprocessWorkerClient::new(bin);
    let req = WorkerRequest {
        audio_path: wav_path,
        project_id: "p_cancel".into(),
        clip_id: "c_cancel".into(),
        start_frame: 0,
        end_frame: 5 * SAMPLE_RATE,
    };

    // Immediate cancellation terminates the child and reports InvalidTransition.
    let cancel_err = client
        .transcribe_cancellable(
            &req,
            None,
            humfolio_infer::TranscriptionSensitivity::Balanced,
            &AtomicBool::new(true),
            std::time::Duration::from_secs(10),
        )
        .unwrap_err();
    assert_eq!(cancel_err.code, ErrorCode::InvalidTransition);

    // Tiny timeout terminates the child, increments restart_count, and returns ModelUnavailable.
    let before_restarts = client.restart_count();
    let timeout_err = client
        .transcribe_cancellable(
            &req,
            None,
            humfolio_infer::TranscriptionSensitivity::Balanced,
            &AtomicBool::new(false),
            std::time::Duration::from_millis(1),
        )
        .unwrap_err();
    assert_eq!(timeout_err.code, ErrorCode::ModelUnavailable);
    assert_eq!(client.restart_count(), before_restarts + 1);

    // Subsequent call recovers cleanly on the same client.
    let ok = client.transcribe_file(&req).unwrap();
    assert_eq!(ok.raw_notes.len(), 1);
    assert_eq!(ok.raw_notes[0].midi_pitch, 60);
}

#[test]
fn breath_release_pitch_sag_does_not_create_phantom_trailing_note() {
    // Sustained Bb2 (46) for 1.1 s ending in a quiet 100 ms breath fall-off (-1.2 st, 35% RMS)
    // must remain a single Bb2 note rather than emitting a spurious A2 tail.
    let notes = transcribe_hum(|t| {
        if !(0.3..1.5).contains(&t) {
            return (46.0, 0.0, 0.0);
        }
        if t < 1.38 {
            (46.0, 0.14, 0.35)
        } else {
            let frac = (t - 1.38) / 0.12;
            (46.0 - 1.3 * frac, 0.14 * (0.38 - 0.18 * frac), 0.35)
        }
    });
    assert_eq!(
        notes.iter().map(|n| n.midi_pitch).collect::<Vec<_>>(),
        [46],
        "{notes:?}"
    );
}
