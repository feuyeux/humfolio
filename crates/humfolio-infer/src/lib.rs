#![forbid(unsafe_code)]

//! Humfolio vocal transcription adapters, license gate (`HR-05`), worker recovery (`02 §9`),
//! and `mir_eval`-compatible evaluator (`WP-05`).

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::fn_params_excessive_bools,
    reason = "Audio sample indices and YIN pitch arithmetic are bounded non-negative 16 kHz frame quantities; evaluator options are explicit command flags."
)]

mod accent;
pub use accent::quantize_clip;
pub mod evaluator;
pub mod onnx_tract;
mod pyin;
mod review;
mod segmentation;
mod spectrum;
pub mod worker_ipc;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use humfolio_core::{
    DoubtReason, ErrorCode, HumfolioError, NoteSource, RawNote, Result, SAMPLE_RATE,
};
use humfolio_media::PreparedClip;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use evaluator::{
    evaluate_k2a, evaluate_k2b_meter, evaluate_k2b_rhythm, verify_executor_parity, EvalNote,
    PrfMetrics,
};
pub use worker_ipc::{
    SubprocessWorkerClient, WorkerRequest, WorkerResponse, WorkerTranscription, MAX_IPC_MSG_BYTES,
};

/// Model backend choice (`02 §4`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutorBackend {
    /// Built-in deterministic Rust YIN + onset tracker (zero external weights; always offline).
    LocalYinDsp,
    /// `tract` pure-Rust ONNX executor (first choice for GAME/SOME).
    TractCpu,
    /// `ort` ONNX Runtime native compatibility fallback.
    OrtCpu,
}

/// Asset license manifest entry (`HR-05 / D5 / 02 §9`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetLicenseEntry {
    pub asset_id: String,
    pub version: String,
    pub sha256: String,
    pub license_spdx: String,
    /// Must be explicitly audited & approved before public/commercial packaging (`HR-05`).
    pub distribution_approved: bool,
    pub notes: String,
}

/// Enforce `HR-05 / D5`: reject any unverified or non-commercial (`CC-BY-NC-SA-4.0`) asset before distribution.
pub fn audit_release_licenses(entries: &[AssetLicenseEntry]) -> Result<()> {
    for entry in entries {
        let spdx_upper = entry.license_spdx.to_ascii_uppercase();
        if !entry.distribution_approved || spdx_upper.contains("BY-NC") {
            return Err(HumfolioError::new(
                ErrorCode::LicenseUnverified,
                format!(
                    "asset '{}' ({}) has license '{}' (approved={}); distribution blocked per HR-05",
                    entry.asset_id, entry.version, entry.license_spdx, entry.distribution_approved
                ),
            ));
        }
    }
    Ok(())
}

/// Known GAME v1.0.3 & SOME reference manifest entries (flagged unapproved for commercial bundling per `02 §4`).
pub fn default_reference_model_licenses() -> Vec<AssetLicenseEntry> {
    vec![
        AssetLicenseEntry {
            asset_id: "openvpi/GAME-1.0.3-small".into(),
            version: "1.0.3".into(),
            sha256: "unverified-download-required".into(),
            license_spdx: "CC-BY-NC-SA-4.0".into(),
            distribution_approved: false,
            notes: "Dev pipeline verification only; replace with commercially licensed weights before release.".into(),
        },
        AssetLicenseEntry {
            asset_id: "openvpi/SOME-0.0.1".into(),
            version: "0.0.1".into(),
            sha256: "unverified-download-required".into(),
            license_spdx: "CC-BY-NC-SA-4.0".into(),
            distribution_approved: false,
            notes: "Reference comparison model only; non-commercial license.".into(),
        },
    ]
}

/// Frozen transcriber configuration (`02 §4 / §7.2`).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelConfig {
    pub backend: ExecutorBackend,
    pub model_path: Option<PathBuf>,
    pub expected_sha256: Option<String>,
    pub analysis_sample_rate: u32,
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            backend: ExecutorBackend::LocalYinDsp,
            model_path: None,
            expected_sha256: None,
            analysis_sample_rate: 16_000,
        }
    }
}

/// Output of `Transcriber::transcribe`.
#[derive(Clone, Debug)]
pub struct TranscriptionOutput {
    pub raw_notes: Vec<RawNote>,
    pub backend_used: ExecutorBackend,
    pub frame_f0_hz: Vec<f32>,
}

/// Normative `Transcriber` contract (`02 §7.2`).
pub trait Transcriber: Send + Sync {
    /// Fixed calibration self-check; returns `MODEL_UNAVAILABLE` if weights/tensors fail.
    fn self_check(&self, cfg: &ModelConfig) -> Result<()>;

    /// Extract raw vocal notes with cooperative cancellation and exact project-zero timing (`I-02`).
    fn transcribe(
        &self,
        clip: &PreparedClip,
        cfg: &ModelConfig,
        cancel: &AtomicBool,
    ) -> Result<TranscriptionOutput>;
}

/// Sensitivity preset for local YIN vocal-to-melody transcription.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptionSensitivity {
    /// Rejects quiet noise aggressively; best for noisy rooms or hummed drafts.
    Gentle,
    /// Balanced default for clean singing and humming.
    #[default]
    Balanced,
    /// Captures softer voices and quicker ornamental notes.
    Sensitive,
}

impl TranscriptionSensitivity {
    pub const ALL: [Self; 3] = [Self::Gentle, Self::Balanced, Self::Sensitive];

    pub const fn yin_threshold(self) -> f32 {
        match self {
            Self::Gentle => humfolio_core::POLICY.yin_thresholds[0],
            Self::Balanced => humfolio_core::POLICY.yin_thresholds[1],
            Self::Sensitive => humfolio_core::POLICY.yin_thresholds[2],
        }
    }

    pub const fn rms_gate(self) -> f32 {
        match self {
            Self::Gentle => 0.008,
            Self::Balanced => 0.003,
            Self::Sensitive => 0.0015,
        }
    }

    pub const fn min_note_frames(self) -> usize {
        match self {
            Self::Gentle => 10,   // 100 ms
            Self::Balanced => 7,  // 70 ms
            Self::Sensitive => 4, // 40 ms
        }
    }

    pub const fn pitch_change_st(self) -> f32 {
        match self {
            Self::Gentle => 0.72,
            Self::Balanced => 0.65,
            Self::Sensitive => 0.55,
        }
    }

    pub const fn gap_bridge_frames(self) -> usize {
        match self {
            Self::Gentle => 7,
            Self::Balanced => 5,
            Self::Sensitive => 2,
        }
    }
}

/// Pure-Rust zero-phase bandpass + multi-candidate pYIN + Viterbi HMM + plateau segmentation transcriber.
///
/// Tracks vocal fundamentals cleanly across breathiness, strong 2nd/3rd harmonics, onset scoops,
/// legato glides, and repeated same-pitch syllables (< 5 cents steady-tone precision).
#[derive(Clone, Debug, Default)]
pub struct LocalYinTranscriber;

impl LocalYinTranscriber {
    const FS: usize = pyin::FS;
    const HOP: usize = pyin::HOP;
    const WIN: usize = pyin::WIN;
    const MAX_LAG: usize = pyin::MAX_LAG;

    /// Bridge tiny consonant/breath unvoiced gaps when neighboring pitches agree.
    fn bridge_short_gaps(frame_midi: &mut [Option<f32>], rms: &[f32], max_gap: usize) {
        if max_gap == 0 || frame_midi.len() < 3 {
            return;
        }
        let mut i = 1usize;
        while i + 1 < frame_midi.len() {
            if frame_midi[i].is_some() {
                i += 1;
                continue;
            }
            let Some(prev_m) = frame_midi[i - 1] else {
                i += 1;
                continue;
            };
            let mut j = i;
            while j < frame_midi.len() && frame_midi[j].is_none() && j - i <= max_gap {
                j += 1;
            }
            if j < frame_midi.len() && j - i <= max_gap {
                if let Some(next_m) = frame_midi[j] {
                    let floor = rms[i - 1].min(rms[j]) * 0.3;
                    if (next_m - prev_m).abs() <= 0.95 && rms[i..j].iter().all(|&v| v > floor) {
                        let fill = 0.5 * (prev_m + next_m);
                        for slot in &mut frame_midi[i..j] {
                            *slot = Some(fill);
                        }
                    }
                }
            }
            i = j.max(i + 1);
        }
    }

    /// 3-frame median smoothing to suppress any residual isolated 1-frame spike.
    fn median_smooth_midi(frame_midi: &[Option<f32>]) -> Vec<Option<f32>> {
        let n = frame_midi.len();
        if n < 3 {
            return frame_midi.to_vec();
        }
        let mut out = frame_midi.to_vec();
        for i in 1..(n - 1) {
            if let (Some(a), Some(b), Some(c)) =
                (frame_midi[i - 1], frame_midi[i], frame_midi[i + 1])
            {
                let mut triple = [a, b, c];
                triple.sort_by(f32::total_cmp);
                out[i] = Some(triple[1]);
            }
        }
        out
    }

    /// Transcribe vocal audio to raw melodic notes using explicit sensitivity controls.
    pub fn transcribe_with_sensitivity(
        &self,
        clip: &PreparedClip,
        cfg: &ModelConfig,
        sensitivity: TranscriptionSensitivity,
        cancel: &AtomicBool,
    ) -> Result<TranscriptionOutput> {
        self.self_check(cfg)?;
        let mut tracked = pyin::track_pitch_viterbi(&clip.analysis_mono_16k, sensitivity, cancel)?;

        // Clean tiny consonant gaps and residual 1-frame spikes before plateau segmentation
        Self::bridge_short_gaps(
            &mut tracked.frame_midi,
            &tracked.frame_rms,
            sensitivity.gap_bridge_frames(),
        );
        let smoothed_midi = Self::median_smooth_midi(&tracked.frame_midi);

        let mut raw_notes = Vec::<RawNote>::new();
        let hop_sec = Self::HOP as f64 / Self::FS as f64;
        for note in segmentation::segment(
            &smoothed_midi,
            &tracked.frame_rms,
            &tracked.flux,
            sensitivity,
        ) {
            let midi_pitch = note.midi_pitch;
            let mut doubt_reasons = Vec::new();
            if note.vibrato {
                doubt_reasons.push(DoubtReason::SuspectedVibratoSplit);
            }
            if note.deviation > 0.42 || (note.pitch - f32::from(midi_pitch)).abs() >= 0.42 {
                doubt_reasons.push(DoubtReason::PitchUnstable);
            }
            if note.octave_glitch
                || (note.frames.len() < 12
                    && raw_notes
                        .last()
                        .is_some_and(|prev| prev.midi_pitch.abs_diff(midi_pitch) >= 11))
            {
                doubt_reasons.push(DoubtReason::OctaveJump);
            }
            // Frame measurements refer to the window center, not its left edge.
            let frame_at = |hop: usize| {
                let t = hop as f64 * hop_sec + Self::WIN as f64 / (2. * Self::FS as f64);
                clip.source_clip
                    .map_model_time(clip.trimmed_leading_silence_frames, t)
                    .map(|(frame, _)| frame.min(clip.source_clip.frame_count))
            };
            let start_frame = frame_at(note.frames.start)?;
            let end_frame = frame_at(note.frames.end)?;
            if end_frame > start_frame {
                raw_notes.push(RawNote {
                    event_id: format!("raw_{}", raw_notes.len() + 1),
                    start_frame,
                    end_frame,
                    midi_pitch,
                    continuous_pitch: note.pitch,
                    pitch_curve_ref: None,
                    source: NoteSource::Model,
                    doubt_reasons,
                });
            }
        }

        review::refine_edges(&mut raw_notes, clip);
        // Phrase-level review keeps uncertain events available for listening.
        humfolio_core::quantize::annotate_acoustic_doubts(&mut raw_notes);
        if raw_notes.is_empty() {
            return Err(HumfolioError::new(
                ErrorCode::NoVoice,
                "no sustained melodic notes extracted",
            ));
        }

        Ok(TranscriptionOutput {
            raw_notes,
            backend_used: ExecutorBackend::LocalYinDsp,
            frame_f0_hz: tracked.frame_f0_hz,
        })
    }
}

impl Transcriber for LocalYinTranscriber {
    fn self_check(&self, cfg: &ModelConfig) -> Result<()> {
        if cfg.analysis_sample_rate != 16_000 {
            return Err(HumfolioError::new(
                ErrorCode::ModelUnavailable,
                format!(
                    "LocalYinTranscriber requires 16000 Hz analysis copy, got {}",
                    cfg.analysis_sample_rate
                ),
            ));
        }
        // Calibration check: 0.2 s 200 Hz sine must detect ~200 Hz (within 2 Hz)
        let n = Self::FS / 5;
        let sine: Vec<f32> = (0..n)
            .map(|i| {
                0.4 * (std::f64::consts::TAU * 200.0 * (i as f64) / Self::FS as f64).sin() as f32
            })
            .collect();
        let det = pyin::single_frame_f0_hz(&sine, TranscriptionSensitivity::Balanced).ok_or_else(
            || {
                HumfolioError::new(
                    ErrorCode::ModelUnavailable,
                    "YIN self-check failed on 200 Hz tone",
                )
            },
        )?;
        if !det.is_finite() || (det - 200.0).abs() > 2.0 {
            return Err(HumfolioError::new(
                ErrorCode::ModelUnavailable,
                format!("YIN self-check out of tolerance: expected 200 Hz, got {det:.2} Hz"),
            ));
        }
        // Silence must return None
        if pyin::single_frame_f0_hz(
            &vec![0.0; Self::WIN + Self::MAX_LAG],
            TranscriptionSensitivity::Balanced,
        )
        .is_some()
        {
            return Err(HumfolioError::new(
                ErrorCode::ModelUnavailable,
                "YIN self-check false positive on silence",
            ));
        }
        Ok(())
    }

    fn transcribe(
        &self,
        clip: &PreparedClip,
        cfg: &ModelConfig,
        cancel: &AtomicBool,
    ) -> Result<TranscriptionOutput> {
        self.transcribe_with_sensitivity(clip, cfg, TranscriptionSensitivity::Balanced, cancel)
    }
}

/// ONNX weight verification helper (`02 §4 / T-P03`): fails cleanly with `MODEL_UNAVAILABLE` when
/// weights are missing or SHA-256 differs so the app degrades without crashing.
pub fn verify_onnx_model_file(path: &Path, expected_sha256: Option<&str>) -> Result<String> {
    let bytes = fs::read(path).map_err(|e| {
        HumfolioError::new(
            ErrorCode::ModelUnavailable,
            format!("model weights missing at {}: {e}", path.display()),
        )
    })?;
    if bytes.is_empty() {
        return Err(HumfolioError::new(
            ErrorCode::ModelUnavailable,
            "model weights file is empty",
        ));
    }
    let mut h = Sha256::new();
    h.update(&bytes);
    let digest = hex_lower(&h.finalize());
    if let Some(exp) = expected_sha256 {
        if !exp.eq_ignore_ascii_case(&digest) {
            return Err(HumfolioError::new(
                ErrorCode::ModelUnavailable,
                format!("model SHA-256 mismatch: expected {exp}, got {digest}"),
            ));
        }
    }
    Ok(digest)
}

/// Fault-tolerant worker supervisor catching panics/crashes in transcription workers (`02 §9 / T-P03`).
#[expect(
    missing_debug_implementations,
    reason = "holds a trait-object transcriber that intentionally does not implement Debug"
)]
pub struct WorkerSupervisor {
    transcriber: Arc<dyn Transcriber>,
    restarts: usize,
}

impl WorkerSupervisor {
    pub fn new(transcriber: Arc<dyn Transcriber>) -> Self {
        Self {
            transcriber,
            restarts: 0,
        }
    }

    pub fn restart_count(&self) -> usize {
        self.restarts
    }

    /// Execute transcription inside a panic-isolated worker thread; crashes convert to `MODEL_UNAVAILABLE`
    /// and increment `restarts` so subsequent retries recover cleanly without corrupting host state.
    pub fn run_isolated(
        &mut self,
        clip: PreparedClip,
        cfg: ModelConfig,
        cancel: Arc<AtomicBool>,
    ) -> Result<TranscriptionOutput> {
        let tr = Arc::clone(&self.transcriber);
        let handle = std::thread::spawn(move || tr.transcribe(&clip, &cfg, &cancel));
        match handle.join() {
            Ok(res) => res,
            Err(_) => {
                self.restarts += 1;
                Err(HumfolioError::new(
                    ErrorCode::ModelUnavailable,
                    "transcription worker crashed; worker restarted for manual retry",
                ))
            }
        }
    }
}

/// Convert MIDI-only model output `(onset_sec, offset_sec, pitch)` back to project `RawNote`s using
/// the clip's exact `trimmed_leading_silence_frames`, NEVER applying post-selected BPM (`02 §7.2`).
pub fn raw_notes_from_timed_midi(
    clip: &PreparedClip,
    events: &[(f64, f64, u8)],
) -> Result<Vec<RawNote>> {
    let mut out = Vec::with_capacity(events.len());
    for (idx, &(s_sec, e_sec, pitch)) in events.iter().enumerate() {
        let (sf, _) = clip
            .source_clip
            .map_model_time(clip.trimmed_leading_silence_frames, s_sec)?;
        let (ef, _) = clip
            .source_clip
            .map_model_time(clip.trimmed_leading_silence_frames, e_sec)?;
        if ef > sf {
            out.push(RawNote {
                event_id: format!("midi_{}", idx + 1),
                start_frame: sf,
                end_frame: ef,
                midi_pitch: pitch,
                continuous_pitch: f32::from(pitch),
                pitch_curve_ref: None,
                source: NoteSource::Model,
                doubt_reasons: Vec::new(),
            });
        }
    }
    Ok(out)
}

/// Helper for converting `RawNote` list to `EvalNote`s at 48 kHz for `evaluate_k2a`.
pub fn raw_notes_to_eval(notes: &[RawNote]) -> Vec<EvalNote> {
    notes
        .iter()
        .map(|n| EvalNote {
            onset_sec: n.start_frame as f64 / SAMPLE_RATE as f64,
            offset_sec: n.end_frame as f64 / SAMPLE_RATE as f64,
            midi_pitch: f64::from(n.continuous_pitch),
        })
        .collect()
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}
