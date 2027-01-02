#![forbid(unsafe_code)]

//! Normative core entities (`02-技术实现.md §8.2`) and invariants I-01, I-02, I-04, I-08.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    allowed_clip_frames, ErrorCode, HarmonyFlavor, HumfolioError, Locale, Result, TrackTimbre,
    MAX_BPM, MAX_MIDI_PITCH, MAX_RELIABLE_RESIDUAL_P95_MS, MIN_BPM, SAMPLE_RATE, TICKS_PER_QUARTER,
};

/// Project lifecycle state (`02 §8.3`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectStatus {
    TempEmpty,
    HasClip,
    Drafted,
    Locked,
    Deleting,
    Deleted,
}

/// Top-level project aggregate metadata (`02 §8.2`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub project_id: String,
    pub title: String,
    pub rev: u64,
    pub status: ProjectStatus,
    pub saved: bool,
    pub active_clip_id: Option<String>,
    pub active_draft_id: Option<String>,
    pub active_melody_id: Option<String>,
    pub active_arrangement_id: Option<String>,
    /// Last selected versions, keyed by locked melody. Older snapshots omit these.
    #[serde(default)]
    pub selected_arrangements: BTreeMap<String, String>,
    #[serde(default)]
    pub selected_beat_maps: BTreeMap<String, String>,
    pub created_at: u64,
    pub updated_at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum OriginKind {
    Recorded,
    Imported,
}

/// Immutable vocal audio clip with project zero anchored at selection start (`I-02`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceClip {
    pub clip_id: String,
    pub project_id: String,
    /// Offset in 48 kHz frames within original external file. Stored separately; NEVER re-added on reopen.
    pub source_offset_frames: u64,
    pub frame_count: u64,
    pub sample_rate: u64,
    pub channels: u16,
    pub sha256: String,
    pub origin_kind: OriginKind,
    pub created_at: u64,
}

impl SourceClip {
    /// Validate clip bounds (`I-02 / D4`: 48 kHz, 5–120 s inclusive).
    pub fn validate(&self) -> Result<()> {
        if self.sample_rate != SAMPLE_RATE {
            return Err(HumfolioError::new(
                ErrorCode::UnsupportedAudio,
                format!(
                    "internal SourceClip sampleRate must be {SAMPLE_RATE} Hz, got {}",
                    self.sample_rate
                ),
            ));
        }
        if !allowed_clip_frames(self.frame_count) {
            return Err(HumfolioError::new(
                ErrorCode::ClipRange,
                format!(
                    "clip frameCount {} outside allowed 5-120s range [240000, 5760000]",
                    self.frame_count
                ),
            ));
        }
        if self.channels == 0 {
            return Err(HumfolioError::new(
                ErrorCode::UnsupportedAudio,
                "clip channels must be >= 1",
            ));
        }
        Ok(())
    }

    /// Map model-relative time (in seconds after trimmed leading silence) to project frame
    /// (`frame = 0` at selection start) and absolute source-file seconds (`02 §7.1 / T-C05`).
    ///
    /// Example: source offset 12.0 s (`576_000`), trimmed silence 0.4 s (`19_200`),
    /// model onset 0.2 s (`9_600`) -> project frame `28_800` (0.6 s), source time `12.6 s`.
    pub fn map_model_time(
        &self,
        trimmed_leading_silence_frames: u64,
        model_sec: f64,
    ) -> Result<(u64, f64)> {
        if !model_sec.is_finite() || model_sec < 0.0 {
            return Err(HumfolioError::new(
                ErrorCode::UnsupportedAudio,
                "model timestamp must be finite and non-negative",
            ));
        }
        let model_frames = (model_sec * SAMPLE_RATE as f64).round() as u64;
        let project_frame = trimmed_leading_silence_frames
            .checked_add(model_frames)
            .ok_or_else(|| HumfolioError::new(ErrorCode::ClipRange, "frame overflow"))?;
        let source_sec =
            (self.source_offset_frames.saturating_add(project_frame)) as f64 / SAMPLE_RATE as f64;
        Ok((project_frame, source_sec))
    }

    /// Convert a project-relative frame back to original external source seconds without mutating offset.
    pub fn project_frame_to_source_sec(&self, project_frame: u64) -> f64 {
        (self.source_offset_frames.saturating_add(project_frame)) as f64 / SAMPLE_RATE as f64
    }

    /// Clip duration in seconds.
    pub fn duration_sec(&self) -> f64 {
        self.frame_count as f64 / self.sample_rate as f64
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum NoteSource {
    Model,
    Manual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoubtReason {
    SuspectedVibratoSplit,
    PitchUnstable,
    SplitConflict,
    BeatDeviation,
    OctaveJump,
    TripletApproximation,
    MultiVoiceOrNoise,
}

/// Pre-quantization acoustic note extracted by `Transcriber` (`02 §7.2 / §8.2`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawNote {
    pub event_id: String,
    pub start_frame: u64,
    pub end_frame: u64,
    pub midi_pitch: u8,
    /// Continuous fractional MIDI pitch contour mean (for vibrato/portamento inspection).
    pub continuous_pitch: f32,
    pub pitch_curve_ref: Option<String>,
    pub source: NoteSource,
    #[serde(default)]
    pub doubt_reasons: Vec<DoubtReason>,
}

/// Symbolic score note (`02 §8.2`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoreNote {
    pub event_id: String,
    pub pitch: u8,
    pub onset_tick: u64,
    pub duration_tick: u64,
    #[serde(default)]
    pub source_event_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_frame_range: Option<(u64, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spelling_override: Option<String>,
    #[serde(default)]
    pub confirmed_doubt: bool,
    #[serde(default)]
    pub doubt_reasons: Vec<DoubtReason>,
}

impl ScoreNote {
    pub fn end_tick(&self) -> Option<u64> {
        self.onset_tick.checked_add(self.duration_tick)
    }
}

/// Supported time signatures (`01 §2 / 02 D4`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Meter {
    #[serde(rename = "3/4")]
    ThreeFour,
    #[serde(rename = "4/4")]
    FourFour,
}

impl Meter {
    pub const fn beats_per_bar(self) -> u8 {
        match self {
            Self::ThreeFour => 3,
            Self::FourFour => 4,
        }
    }

    pub const fn beat_unit(self) -> u8 {
        4
    }

    pub const fn bar_ticks(self) -> u64 {
        (self.beats_per_bar() as u64) * TICKS_PER_QUARTER
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyMode {
    Major,
    Minor,
}

/// Key signature controlling pitch spelling ONLY — never transposes MIDI pitches (`01 R06`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeySignature {
    /// Pitch class 0..=11 (C=0, C#=1, ..., B=11).
    pub tonic_pc: u8,
    pub mode: KeyMode,
    /// Circle-of-fifths count (-7..=+7); negative prefers flats, non-negative prefers sharps.
    pub fifths: i8,
}

impl KeySignature {
    pub const C_MAJOR: Self = Self {
        tonic_pc: 0,
        mode: KeyMode::Major,
        fifths: 0,
    };

    pub const fn new(tonic_pc: u8, mode: KeyMode, fifths: i8) -> Self {
        Self {
            tonic_pc: tonic_pc % 12,
            mode,
            fifths,
        }
    }

    /// Spell a MIDI pitch (e.g. `67 -> "G4"`, `68 -> "G#4"` or `"Ab4"`). Never alters `midi`.
    pub fn spell_pitch(self, midi: u8) -> String {
        const SHARPS: [&str; 12] = [
            "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
        ];
        const FLATS: [&str; 12] = [
            "C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B",
        ];
        let pc = (midi % 12) as usize;
        let octave = (midi as i32 / 12) - 1;
        let name = if self.fifths < 0 {
            FLATS[pc]
        } else {
            SHARPS[pc]
        };
        format!("{name}{octave}")
    }

    /// Diatonic pitch classes for this key.
    pub fn scale_pcs(self) -> [u8; 7] {
        let intervals: [u8; 7] = match self.mode {
            KeyMode::Major => [0, 2, 4, 5, 7, 9, 11],
            KeyMode::Minor => [0, 2, 3, 5, 7, 8, 10],
        };
        intervals.map(|i| (self.tonic_pc + i) % 12)
    }
}

/// Editable melody draft (`02 §8.2`). Every edit, undo, and redo increments `draft_rev`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    pub draft_id: String,
    pub project_id: String,
    pub draft_rev: u64,
    pub base_melody_id: Option<String>,
    pub clip_id: String,
    pub meter: Meter,
    pub bpm: u16,
    pub key_sig: KeySignature,
    pub pickup_ticks: u64,
    pub has_beat_grid: bool,
    pub notes: Vec<ScoreNote>,
    #[serde(default)]
    pub manual_edit_ids: Vec<String>,
}

/// Validate single-voice, non-empty, legal pitch, positive duration, non-overlapping notes (`R07`).
pub fn validate_single_voice(notes: &[ScoreNote]) -> Result<()> {
    if notes.is_empty() {
        return Err(HumfolioError::new(
            ErrorCode::InvalidTransition,
            "cannot lock empty melody draft",
        ));
    }
    let mut prev_end: u64 = 0;
    let mut prev_id: Option<&str> = None;
    let mut seen_ids = BTreeSet::new();
    for n in notes {
        if !seen_ids.insert(n.event_id.as_str()) {
            return Err(HumfolioError::new(
                ErrorCode::NoteOverlap,
                format!("duplicate eventId '{}'", n.event_id),
            )
            .with_events(vec![n.event_id.clone()]));
        }
        if n.pitch > MAX_MIDI_PITCH {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                format!("illegal MIDI pitch {} (> 127)", n.pitch),
            )
            .with_events(vec![n.event_id.clone()]));
        }
        if n.duration_tick == 0 {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                format!("note '{}' must have durationTick > 0", n.event_id),
            )
            .with_events(vec![n.event_id.clone()]));
        }
        if n.onset_tick < prev_end {
            let mut ids = Vec::new();
            if let Some(pid) = prev_id {
                ids.push(pid.to_string());
            }
            ids.push(n.event_id.clone());
            return Err(HumfolioError::new(
                ErrorCode::NoteOverlap,
                format!(
                    "note '{}' onset {} overlaps previous end {}",
                    n.event_id, n.onset_tick, prev_end
                ),
            )
            .with_events(ids));
        }
        let end = n.end_tick().ok_or_else(|| {
            HumfolioError::new(ErrorCode::InvalidTransition, "note tick overflow")
        })?;
        prev_end = end;
        prev_id = Some(n.event_id.as_str());
    }
    Ok(())
}

/// Permanently immutable locked melody snapshot (`I-01`).
///
/// Fields are private to prevent accidental in-place mutation outside construction/deserialization.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Melody {
    melody_id: String,
    project_id: String,
    version_no: u32,
    draft_rev: u64,
    meter: Meter,
    bpm: u16,
    pickup_ticks: u64,
    key_sig: KeySignature,
    notes: Vec<ScoreNote>,
    content_hash: String,
    locked_at: u64,
}

impl Melody {
    /// Lock a validated `Draft` into a read-only `Melody` (`R07 / I-01`).
    pub fn lock_from_draft(
        draft: &Draft,
        melody_id: String,
        version_no: u32,
        locked_at: u64,
    ) -> Result<Self> {
        if !draft.has_beat_grid {
            return Err(HumfolioError::new(
                ErrorCode::InvalidBeatMap,
                "draft lacks a beat grid; tap beats or quantize before locking",
            ));
        }
        if !(MIN_BPM..=MAX_BPM).contains(&draft.bpm) {
            return Err(HumfolioError::new(
                ErrorCode::InvalidBeatMap,
                format!("draft BPM {} outside [{MIN_BPM}, {MAX_BPM}]", draft.bpm),
            ));
        }
        let mut sorted = draft.notes.clone();
        sorted.sort_by(|a, b| {
            a.onset_tick
                .cmp(&b.onset_tick)
                .then_with(|| a.event_id.cmp(&b.event_id))
        });
        validate_single_voice(&sorted)?;
        let content_hash = Self::compute_hash(&sorted, draft.meter, draft.pickup_ticks);
        Ok(Self {
            melody_id,
            project_id: draft.project_id.clone(),
            version_no,
            draft_rev: draft.draft_rev,
            meter: draft.meter,
            bpm: draft.bpm,
            pickup_ticks: draft.pickup_ticks,
            key_sig: draft.key_sig,
            notes: sorted,
            content_hash,
            locked_at,
        })
    }

    fn compute_hash(notes: &[ScoreNote], meter: Meter, pickup_ticks: u64) -> String {
        let mut h = Sha256::new();
        h.update(b"humfolio-melody-v1\n");
        h.update([meter.beats_per_bar(), meter.beat_unit()]);
        h.update(pickup_ticks.to_le_bytes());
        for n in notes {
            h.update(n.event_id.as_bytes());
            h.update([0u8, n.pitch]);
            h.update(n.onset_tick.to_le_bytes());
            h.update(n.duration_tick.to_le_bytes());
        }
        hex_lower(&h.finalize())
    }

    pub fn melody_id(&self) -> &str {
        &self.melody_id
    }
    pub fn project_id(&self) -> &str {
        &self.project_id
    }
    pub fn version_no(&self) -> u32 {
        self.version_no
    }
    pub fn draft_rev(&self) -> u64 {
        self.draft_rev
    }
    pub fn meter(&self) -> Meter {
        self.meter
    }
    pub fn bpm(&self) -> u16 {
        self.bpm
    }
    pub fn pickup_ticks(&self) -> u64 {
        self.pickup_ticks
    }
    pub fn key_sig(&self) -> KeySignature {
        self.key_sig
    }
    pub fn notes(&self) -> &[ScoreNote] {
        &self.notes
    }
    pub fn content_hash(&self) -> &str {
        &self.content_hash
    }
    pub fn locked_at(&self) -> u64 {
        self.locked_at
    }

    /// Total duration in ticks up to the end of the last note.
    pub fn end_tick(&self) -> u64 {
        self.notes.last().and_then(|n| n.end_tick()).unwrap_or(0)
    }

    /// Verify internal `(eventId, pitch, onsetTick, durationTick)` identity (`I-01 / K3`).
    pub fn verify_unchanged(&self, candidate: &[ScoreNote]) -> Result<()> {
        if self.notes.len() != candidate.len() {
            return Err(HumfolioError::new(
                ErrorCode::MelodyChanged,
                format!(
                    "melody note count mismatch: locked {}, candidate {}",
                    self.notes.len(),
                    candidate.len()
                ),
            ));
        }
        for (idx, (a, b)) in self.notes.iter().zip(candidate.iter()).enumerate() {
            if a.event_id != b.event_id
                || a.pitch != b.pitch
                || a.onset_tick != b.onset_tick
                || a.duration_tick != b.duration_tick
            {
                return Err(HumfolioError::new(
                    ErrorCode::MelodyChanged,
                    format!(
                        "melody mutated at index {idx}: locked ({}, {}, {}, {}), got ({}, {}, {}, {})",
                        a.event_id,
                        a.pitch,
                        a.onset_tick,
                        a.duration_tick,
                        b.event_id,
                        b.pitch,
                        b.onset_tick,
                        b.duration_tick
                    ),
                )
                .with_events(vec![a.event_id.clone()]));
            }
        }
        Ok(())
    }

    /// Verify external format round-trip `(pitch, onsetTick, durationTick)` when `eventId` is absent (`02 §8.2`).
    pub fn verify_external_roundtrip(&self, roundtripped: &[(u8, u64, u64)]) -> Result<()> {
        if self.notes.len() != roundtripped.len() {
            return Err(HumfolioError::new(
                ErrorCode::MelodyChanged,
                format!(
                    "external round-trip note count mismatch: locked {}, got {}",
                    self.notes.len(),
                    roundtripped.len()
                ),
            ));
        }
        for (idx, (a, &(pitch, onset, dur))) in
            self.notes.iter().zip(roundtripped.iter()).enumerate()
        {
            if a.pitch != pitch || a.onset_tick != onset || a.duration_tick != dur {
                return Err(HumfolioError::new(
                    ErrorCode::MelodyChanged,
                    format!(
                        "external round-trip mismatch at note {idx}: expected ({}, {}, {}), got ({pitch}, {onset}, {dur})",
                        a.pitch, a.onset_tick, a.duration_tick
                    ),
                )
                .with_events(vec![a.event_id.clone()]));
            }
        }
        Ok(())
    }
}

/// Single `(tick, frame)` anchor inside a `BeatMap` (`02 §7.3`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeatAnchor {
    pub tick: u64,
    /// Project-relative 48 kHz audio frame index.
    pub frame: u64,
}

impl BeatAnchor {
    pub fn from_sec(tick: u64, sec: f64) -> Result<Self> {
        if !sec.is_finite() || sec < 0.0 {
            return Err(HumfolioError::new(
                ErrorCode::InvalidBeatMap,
                "anchor seconds must be finite and non-negative",
            ));
        }
        Ok(Self {
            tick,
            frame: (sec * SAMPLE_RATE as f64).round() as u64,
        })
    }

    pub fn sec(self) -> f64 {
        self.frame as f64 / SAMPLE_RATE as f64
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum BeatMapQuality {
    Reliable,
    Unreliable,
}

/// Strictly monotonic `(tick, frame)` mapping between symbolic score and vocal audio (`I-04`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeatMap {
    pub map_id: String,
    pub project_id: String,
    pub melody_id: String,
    anchors: Vec<BeatAnchor>,
    pub quality: BeatMapQuality,
    pub residual_p95_ms: Option<f64>,
    pub created_at: u64,
}

impl BeatMap {
    /// Construct a validated `BeatMap`. Rejects < 2 anchors or any non-strictly-increasing axis (`I-04`).
    pub fn new(
        map_id: String,
        project_id: String,
        melody_id: String,
        anchors: Vec<BeatAnchor>,
        residual_p95_ms: Option<f64>,
        created_at: u64,
    ) -> Result<Self> {
        if anchors.len() < 2
            || anchors
                .windows(2)
                .any(|w| w[1].tick <= w[0].tick || w[1].frame <= w[0].frame)
        {
            return Err(HumfolioError::new(
                ErrorCode::InvalidBeatMap,
                "BeatMap requires >= 2 anchors strictly increasing on both tick and frame",
            ));
        }
        let quality = match residual_p95_ms {
            Some(ms) if ms.is_finite() && (0.0..=MAX_RELIABLE_RESIDUAL_P95_MS).contains(&ms) => {
                BeatMapQuality::Reliable
            }
            _ => BeatMapQuality::Unreliable,
        };
        Ok(Self {
            map_id,
            project_id,
            melody_id,
            anchors,
            quality,
            residual_p95_ms,
            created_at,
        })
    }

    pub fn anchors(&self) -> &[BeatAnchor] {
        &self.anchors
    }

    /// Nearest 48 kHz frame (half-up rounding), returning `None` outside `[first, last]` (no blind extrapolation).
    pub fn frame_at(&self, tick: u64) -> Option<u64> {
        let i = self.anchors.partition_point(|a| a.tick < tick);
        let b = *self.anchors.get(i)?;
        if b.tick == tick {
            return Some(b.frame);
        }
        let a = *self.anchors.get(i.checked_sub(1)?)?;
        let num = u128::from(tick - a.tick) * u128::from(b.frame - a.frame);
        let den = u128::from(b.tick - a.tick);
        Some(a.frame + ((num + den / 2) / den) as u64)
    }

    /// Interpolated seconds at `tick` (returns `None` outside anchored domain).
    pub fn sec_at(&self, tick: u64) -> Option<f64> {
        self.frame_at(tick).map(|f| f as f64 / SAMPLE_RATE as f64)
    }

    /// Inverse mapping: nearest tick for a given 48 kHz project frame.
    pub fn tick_at_frame(&self, frame: u64) -> Option<u64> {
        let i = self.anchors.partition_point(|a| a.frame < frame);
        let b = *self.anchors.get(i)?;
        if b.frame == frame {
            return Some(b.tick);
        }
        let a = *self.anchors.get(i.checked_sub(1)?)?;
        let num = u128::from(frame - a.frame) * u128::from(b.tick - a.tick);
        let den = u128::from(b.frame - a.frame);
        Some(a.tick + ((num + den / 2) / den) as u64)
    }

    /// Whether synchronized FollowVocal playback and vocal-mix WAV export are allowed (`I-04`).
    pub fn is_reliable_for(&self, melody_id: &str) -> bool {
        self.melody_id == melody_id && self.quality == BeatMapQuality::Reliable
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    PianoBallad,
    LightPop,
    AcousticGuitar,
    WarmStrings,
    CityPop,
    JazzLounge,
    Cinematic,
    LofiChill,
}

impl Style {
    pub const ALL: [Self; 8] = [
        Self::PianoBallad,
        Self::LightPop,
        Self::AcousticGuitar,
        Self::WarmStrings,
        Self::CityPop,
        Self::JazzLounge,
        Self::Cinematic,
        Self::LofiChill,
    ];
}

/// Arrangement rhythmic texture density (`Sparse` / `Balanced` / `Full`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArrangeDensity {
    Sparse,
    #[default]
    Balanced,
    Full,
}

impl ArrangeDensity {
    pub const ALL: [Self; 3] = [Self::Sparse, Self::Balanced, Self::Full];
}

/// Playback and full-song export timbre for the locked lead `Melody` guide (`I-05`: never exported in pure backing).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeadTimbre {
    #[default]
    Piano,
    ElectricPiano,
    AcousticGuitar,
    Strings,
    Violin,
    Flute,
    Saxophone,
    SynthLead,
}

impl LeadTimbre {
    pub const ALL: [Self; 8] = [
        Self::Piano,
        Self::ElectricPiano,
        Self::AcousticGuitar,
        Self::Strings,
        Self::Violin,
        Self::Flute,
        Self::Saxophone,
        Self::SynthLead,
    ];

    pub const fn gm_program(self) -> u8 {
        match self {
            Self::Piano => 0,
            Self::ElectricPiano => 4,
            Self::AcousticGuitar => 25,
            Self::Strings => 48,
            Self::Violin => 40,
            Self::Flute => 73,
            Self::Saxophone => 65,
            Self::SynthLead => 80,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChordQuality {
    Major,
    Minor,
    Diminished,
    Sus2,
    Sus4,
    Add9,
    Sixth,
    Major7,
    Minor7,
    Dominant7,
    HalfDim7,
    Major9,
    Minor9,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChordSymbol {
    pub root_pc: u8,
    pub quality: ChordQuality,
}

impl ChordSymbol {
    pub const fn new(root_pc: u8, quality: ChordQuality) -> Self {
        Self {
            root_pc: root_pc % 12,
            quality,
        }
    }

    pub fn pitch_classes(self) -> Vec<u8> {
        let ints: &[u8] = match self.quality {
            ChordQuality::Major => &[0, 4, 7],
            ChordQuality::Minor => &[0, 3, 7],
            ChordQuality::Diminished => &[0, 3, 6],
            ChordQuality::Sus2 => &[0, 2, 7],
            ChordQuality::Sus4 => &[0, 5, 7],
            ChordQuality::Add9 => &[0, 2, 4, 7],
            ChordQuality::Sixth => &[0, 4, 7, 9],
            ChordQuality::Major7 => &[0, 4, 7, 11],
            ChordQuality::Minor7 => &[0, 3, 7, 10],
            ChordQuality::Dominant7 => &[0, 4, 7, 10],
            ChordQuality::HalfDim7 => &[0, 3, 6, 10],
            ChordQuality::Major9 => &[0, 2, 4, 7, 11],
            ChordQuality::Minor9 => &[0, 2, 3, 7, 10],
        };
        ints.iter().map(|i| (self.root_pc + i) % 12).collect()
    }

    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "the chord spelling toggle is a two-state display choice"
    )]
    pub fn display_name(self, use_flats: bool) -> String {
        const SHARPS: [&str; 12] = [
            "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
        ];
        const FLATS: [&str; 12] = [
            "C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B",
        ];
        let root = if use_flats {
            FLATS[self.root_pc as usize]
        } else {
            SHARPS[self.root_pc as usize]
        };
        let suf = match self.quality {
            ChordQuality::Major => "",
            ChordQuality::Minor => "m",
            ChordQuality::Diminished => "dim",
            ChordQuality::Sus2 => "sus2",
            ChordQuality::Sus4 => "sus4",
            ChordQuality::Add9 => "add9",
            ChordQuality::Sixth => "6",
            ChordQuality::Major7 => "maj7",
            ChordQuality::Minor7 => "m7",
            ChordQuality::Dominant7 => "7",
            ChordQuality::HalfDim7 => "m7b5",
            ChordQuality::Major9 => "maj9",
            ChordQuality::Minor9 => "m9",
        };
        format!("{root}{suf}")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChordSlot {
    /// Ordinary bars start at 1; pickup bar is 0 (`02 §8.4`).
    pub bar_index: u32,
    pub onset_tick: u64,
    pub duration_tick: u64,
    pub chord: ChordSymbol,
    pub alternative: Option<ChordSymbol>,
    pub fixed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackRole {
    MelodyGuide,
    Piano,
    Keyboard,
    Guitar,
    Strings,
    Pad,
    Pluck,
    Bass,
    Drums,
}

impl TrackRole {
    /// All selectable backing accompaniment roles in display order (`I-05`: never includes `MelodyGuide`).
    pub const ALL_BACKING: [Self; 8] = [
        Self::Piano,
        Self::Keyboard,
        Self::Guitar,
        Self::Strings,
        Self::Pad,
        Self::Pluck,
        Self::Bass,
        Self::Drums,
    ];

    /// True iff this role belongs to backing accompaniment (`I-05`: never MelodyGuide).
    pub const fn is_backing(self) -> bool {
        !matches!(self, Self::MelodyGuide)
    }

    pub const fn midi_channel(self) -> u8 {
        match self {
            Self::MelodyGuide => 0,
            Self::Piano => 1,
            Self::Keyboard => 2,
            Self::Bass => 3,
            Self::Guitar => 4,
            Self::Strings => 5,
            Self::Pad => 6,
            Self::Pluck => 7,
            Self::Drums => 9, // GM percussion channel 10 (0-indexed 9)
        }
    }

    pub const fn gm_program(self) -> u8 {
        match self {
            Self::MelodyGuide => 0, // Acoustic Grand Piano
            Self::Piano => 0,       // Acoustic Grand Piano
            Self::Keyboard => 4,    // Electric Piano 1
            Self::Guitar => 25,     // Acoustic Guitar (steel)
            Self::Strings => 48,    // String Ensemble 1
            Self::Pad => 89,        // Warm Pad
            Self::Pluck => 46,      // Orchestral Harp
            Self::Bass => 33,       // Electric Bass (finger)
            Self::Drums => 0,
        }
    }

    pub const fn default_track_id(self) -> &'static str {
        match self {
            Self::MelodyGuide => "trk_guide",
            Self::Piano => "trk_piano",
            Self::Keyboard => "trk_keyboard",
            Self::Guitar => "trk_guitar",
            Self::Strings => "trk_strings",
            Self::Pad => "trk_pad",
            Self::Pluck => "trk_pluck",
            Self::Bass => "trk_bass",
            Self::Drums => "trk_drums",
        }
    }

    pub const fn default_name(self) -> &'static str {
        match self {
            Self::MelodyGuide => "Melody Guide",
            Self::Piano => "Piano",
            Self::Keyboard => "Keyboard",
            Self::Guitar => "Acoustic Guitar",
            Self::Strings => "Strings Ensemble",
            Self::Pad => "Warm Pad",
            Self::Pluck => "Harp & Pluck",
            Self::Bass => "Bass",
            Self::Drums => "Drums",
        }
    }

    pub const fn default_gain_db(self, style: Style) -> f32 {
        match (style, self) {
            (Style::CityPop, Self::Keyboard) => -2.8,
            (Style::CityPop, Self::Guitar) => -5.0,
            (Style::CityPop, Self::Pad) => -7.5,
            (Style::CityPop, Self::Bass) => -2.5,
            (Style::CityPop, Self::Drums) => -2.8,

            (Style::JazzLounge, Self::Piano) => -2.5,
            (Style::JazzLounge, Self::Keyboard) => -5.5,
            (Style::JazzLounge, Self::Bass) => -2.0,
            (Style::JazzLounge, Self::Drums) => -3.5,

            (Style::Cinematic, Self::Piano) => -3.0,
            (Style::Cinematic, Self::Strings) => -3.2,
            (Style::Cinematic, Self::Pad) => -6.8,
            (Style::Cinematic, Self::Pluck) => -4.8,
            (Style::Cinematic, Self::Bass) => -3.5,

            (Style::LofiChill, Self::Keyboard) => -2.5,
            (Style::LofiChill, Self::Guitar) => -4.5,
            (Style::LofiChill, Self::Pad) => -7.0,
            (Style::LofiChill, Self::Pluck) => -5.5,
            (Style::LofiChill, Self::Drums) => -4.2,

            (Style::AcousticGuitar, Self::Bass) => -5.0,
            (Style::AcousticGuitar, Self::Strings) => -7.0,
            (Style::AcousticGuitar, Self::Guitar) => -1.5,
            (Style::PianoBallad, Self::Piano) => 2.5,
            (_, Self::Drums) => -3.0,
            (_, Self::Bass) => -2.2,
            (_, Self::Strings) => -4.5,
            (_, Self::Pad) => -6.0,
            (_, Self::Pluck) => -4.5,
            (_, Self::Guitar) => -3.5,
            (_, Self::Piano | Self::Keyboard | Self::MelodyGuide) => -1.8,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackEvent {
    pub bar_index: u32,
    pub pitch: u8,
    pub onset_tick: u64,
    pub duration_tick: u64,
    pub velocity: u8,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArrangementTrack {
    pub track_id: String,
    pub name: String,
    pub role: TrackRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timbre: Option<TrackTimbre>,
    pub gain_db: f32,
    pub muted: bool,
    pub events: Vec<TrackEvent>,
}

impl ArrangementTrack {
    pub const fn effective_timbre(&self) -> TrackTimbre {
        match self.timbre {
            Some(t) => t,
            None => TrackTimbre::default_for_role(self.role),
        }
    }

    pub const fn effective_gm_program(&self) -> u8 {
        match self.timbre {
            Some(t) => t.gm_program(),
            None => self.role.gm_program(),
        }
    }
}

/// Generated arrangement referencing an immutable `Melody` (`02 §8.2`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Arrangement {
    pub arrangement_id: String,
    pub project_id: String,
    pub melody_id: String,
    pub parent_arrangement_id: Option<String>,
    pub style: Style,
    pub seed: u64,
    #[serde(default)]
    pub lead_timbre: LeadTimbre,
    #[serde(default)]
    pub density: ArrangeDensity,
    #[serde(default)]
    pub harmony_flavor: HarmonyFlavor,
    pub template_version: String,
    pub chords: Vec<ChordSlot>,
    pub fixed_bars: Vec<u32>,
    pub tracks: Vec<ArrangementTrack>,
    pub favorited: bool,
    pub created_at: u64,
}

impl Arrangement {
    /// Returns true if at least one backing track is unmuted and non-empty (`I-05`).
    pub fn has_active_backing_track(&self) -> bool {
        self.tracks
            .iter()
            .any(|t| t.role.is_backing() && !t.muted && !t.events.is_empty())
    }

    /// Extract the current backing instrumentation specs from this arrangement.
    pub fn backing_specs(&self) -> Vec<crate::BackingTrackSpec> {
        self.tracks
            .iter()
            .filter(|t| t.role.is_backing())
            .map(|t| crate::BackingTrackSpec::new(t.role, t.effective_timbre()))
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum PlaybackMode {
    FollowVocal,
    SteadyTempo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum ExportFormat {
    Pdf,
    MusicXml,
    Midi,
    /// Instrumental lead plus the current backing mix.
    WavSong,
    WavBacking,
    WavMix,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportRecord {
    pub export_id: String,
    pub project_id: String,
    pub melody_id: String,
    pub arrangement_id: Option<String>,
    pub mode: PlaybackMode,
    pub map_id: Option<String>,
    pub format: ExportFormat,
    pub output_path: String,
    pub created_at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum JobKind {
    Analyze,
    Arrange,
    Export,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Validating,
    Succeeded,
    Failed,
    Cancelled,
}

impl JobState {
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }

    pub const fn is_cancellable(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobRecord {
    pub job_id: String,
    pub project_id: String,
    pub request_id: String,
    pub kind: JobKind,
    pub base_rev: u64,
    pub payload_hash: String,
    pub state: JobState,
    pub progress: f32,
    pub error_code: Option<ErrorCode>,
    pub result_json: Option<serde_json::Value>,
    pub updated_at: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum ScoreView {
    #[default]
    PitchRoll,
    Staff,
}

/// Device-local display preferences (`I-08`: isolated from `Project` and never bumps `rev`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiPreferences {
    #[serde(default)]
    pub language_override: Option<Locale>,
    #[serde(default)]
    pub view: ScoreView,
    #[serde(default = "default_true")]
    pub show_note_names: bool,
}

fn default_true() -> bool {
    true
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            language_override: None,
            view: ScoreView::PitchRoll,
            show_note_names: true,
        }
    }
}

impl UiPreferences {
    /// Parse untrusted preference JSON with safe fallback: unknown view -> `PitchRoll` (`02 §7.5`).
    pub fn from_json_lossy(raw: &str) -> Self {
        let v: serde_json::Value = match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(_) => return Self::default(),
        };
        let language_override = v
            .get("languageOverride")
            .and_then(|x| x.as_str())
            .and_then(Locale::from_tag);
        let view = match v.get("view").and_then(|x| x.as_str()) {
            Some("Staff") | Some("staff") => ScoreView::Staff,
            _ => ScoreView::PitchRoll,
        };
        let show_note_names = v
            .get("showNoteNames")
            .and_then(|x| x.as_bool())
            .unwrap_or(true);
        Self {
            language_override,
            view,
            show_note_names,
        }
    }
}

/// Transient editor session state (`I-08`: preserved across language/view switches).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct EditorSession {
    pub selected_event_id: Option<String>,
    pub cursor_tick: u64,
    pub loop_range: Option<(u64, u64)>,
    pub playing: bool,
    pub ab_comparing: bool,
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
