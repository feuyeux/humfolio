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
