#![forbid(unsafe_code)]

//! Humfolio pure Rust domain core (`humfolio-core`).
//!
//! Zero platform, UI, audio device, filesystem, or ML runtime dependencies (`02 §1.3`).
//! Enforces invariants I-01, I-02, I-03, I-04, I-05, I-08 at the type and contract level.

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_lossless,
    reason = "Audio frames and musical ticks are non-negative and bounded well below 2^53 by project limits; these casts are deliberate domain arithmetic."
)]

pub mod arrange;
pub(crate) mod arrange_patterns;
pub(crate) mod arrange_rhythm;
pub mod edit;
pub mod error;
pub mod i18n;
pub mod model;
pub mod orchestration;
pub mod policy;
pub use policy::{PolicyProfile, POLICY};
pub mod quantize;
pub mod score_math;

pub use edit::{DraftEditor, EditOp, EditResult, OverlapResolution};
pub use error::{ErrorCode, HumfolioError, Result};
pub use i18n::{resolve_locale, truncate_graphemes, Locale, MessageCatalog};
pub use model::{
    ArrangeDensity, Arrangement, ArrangementTrack, BeatAnchor, BeatMap, BeatMapQuality,
    ChordQuality, ChordSlot, ChordSymbol, DoubtReason, Draft, EditorSession, ExportFormat,
    ExportRecord, JobKind, JobRecord, JobState, KeyMode, KeySignature, LeadTimbre, Melody, Meter,
    NoteSource, OriginKind, PlaybackMode, Project, ProjectStatus, RawNote, ScoreNote, ScoreView,
    SourceClip, Style, TrackEvent, TrackRole, UiPreferences,
};
pub use orchestration::{
    default_instrumentation_for_style, BackingTrackSpec, HarmonyFlavor, TrackTimbre,
};
pub use score_math::{
    build_measure_layout, merge_tied_fragments, split_note_at_bars, MeasureItem, ScoreFragment,
};

/// Internal canonical audio sample rate in Hz (`02 §1.2 D4`).
pub const SAMPLE_RATE: u64 = 48_000;

/// Canonical symbolic resolution: ticks per quarter note (`02 §1.2 D4`).
pub const TICKS_PER_QUARTER: u64 = 480;

/// Minimum allowed selection length: 5 seconds at 48 kHz (`240_000` frames).
pub const MIN_CLIP_FRAMES: u64 = 5 * SAMPLE_RATE;

/// Maximum allowed selection length: 120 seconds at 48 kHz (`5_760_000` frames).
pub const MAX_CLIP_FRAMES: u64 = 120 * SAMPLE_RATE;

/// Maximum allowed imported file size: 50 MiB (`01 R02`).
pub const MAX_IMPORT_BYTES: u64 = 50 * 1024 * 1024;

/// Maximum allowed imported source duration: 600 seconds (`01 R02`).
pub const MAX_IMPORT_SECONDS: u64 = 600;

/// Allowed BPM range (`01 R03 / 02 §7.3`).
pub const MIN_BPM: u16 = 50;
pub const MAX_BPM: u16 = 180;

/// Valid MIDI pitch ceiling (`02 §1.2 D4`).
pub const MAX_MIDI_PITCH: u8 = 127;

/// Interactive vocal pitch-roll editing window (`02 §1.2 D4`).
pub const VOCAL_EDIT_MIN_PITCH: u8 = 28;
pub const VOCAL_EDIT_MAX_PITCH: u8 = 96;

/// Reliable follow-vocal residual threshold in milliseconds (`02 §7.3 / K5`).
pub const MAX_RELIABLE_RESIDUAL_P95_MS: f64 = 100.0;

/// Minimum undo stack depth (`02 §7.5`).
pub const MIN_UNDO_DEPTH: usize = 100;

/// Global product brand name (`02 §1.2 D1`, unified across all 7 languages).
pub const BRAND_NAME: &str = "Humfolio";

/// Validate selection frame count within `[240_000, 5_760_000]` inclusive.
pub const fn allowed_clip_frames(frames: u64) -> bool {
    frames >= MIN_CLIP_FRAMES && frames <= MAX_CLIP_FRAMES
}

/// Convert steady-tempo tick offset to seconds (`480` ticks @ `120 BPM` = `0.50 s`).
pub fn steady_tick_to_sec(tick: u64, bpm: u16) -> f64 {
    (tick as f64) * 60.0 / (TICKS_PER_QUARTER as f64 * bpm as f64)
}

/// Convert steady-tempo tick offset to 48 kHz frames (nearest frame, half up).
pub fn steady_tick_to_frame(tick: u64, bpm: u16) -> Option<u64> {
    if bpm == 0 {
        return None;
    }
    let num = u128::from(tick) * u128::from(SAMPLE_RATE) * 60;
    let den = u128::from(TICKS_PER_QUARTER) * u128::from(bpm);
    Some(((num + den / 2) / den) as u64)
}
