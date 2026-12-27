#![forbid(unsafe_code)]

//! Normative error codes and structured domain errors (`02-技术实现.md §8.5`).

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Unified Humfolio error code enumeration (`02 §8.5`, 16 normative codes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    MicDenied,
    DeviceLost,
    UnsupportedAudio,
    ClipRange,
    NoVoice,
    ModelUnavailable,
    StaleRev,
    RequestConflict,
    InvalidTransition,
    NoteOverlap,
    InvalidBeatMap,
    MelodyChanged,
    AudioAllMuted,
    LicenseUnverified,
    StorageFull,
    ExportFailed,
}

impl ErrorCode {
    /// Canonical uppercase wire name matching `02-技术实现.md §8.5`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MicDenied => "MIC_DENIED",
            Self::DeviceLost => "DEVICE_LOST",
            Self::UnsupportedAudio => "UNSUPPORTED_AUDIO",
            Self::ClipRange => "CLIP_RANGE",
            Self::NoVoice => "NO_VOICE",
            Self::ModelUnavailable => "MODEL_UNAVAILABLE",
            Self::StaleRev => "STALE_REV",
            Self::RequestConflict => "REQUEST_CONFLICT",
            Self::InvalidTransition => "INVALID_TRANSITION",
            Self::NoteOverlap => "NOTE_OVERLAP",
            Self::InvalidBeatMap => "INVALID_BEAT_MAP",
            Self::MelodyChanged => "MELODY_CHANGED",
            Self::AudioAllMuted => "AUDIO_ALL_MUTED",
            Self::LicenseUnverified => "LICENSE_UNVERIFIED",
            Self::StorageFull => "STORAGE_FULL",
            Self::ExportFailed => "EXPORT_FAILED",
        }
    }

    /// Optional HTTP status mapping for `/v1` adapter (`02 §8.4`).
    pub const fn http_status(self) -> u16 {
        match self {
            Self::StaleRev | Self::RequestConflict | Self::InvalidTransition => 409,
            Self::ClipRange
            | Self::NoteOverlap
            | Self::InvalidBeatMap
            | Self::UnsupportedAudio
            | Self::NoVoice
            | Self::AudioAllMuted => 422,
            Self::MicDenied | Self::LicenseUnverified => 403,
            Self::ModelUnavailable | Self::DeviceLost => 503,
            Self::StorageFull => 507,
            Self::MelodyChanged | Self::ExportFailed => 500,
        }
    }
}

/// Structured domain error carrying normative code and diagnostic metadata.
#[derive(Clone, Debug, PartialEq, Eq, Error, Serialize, Deserialize)]
#[error("[{code:?}] {message}")]
pub struct HumfolioError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related_event_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_rev: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_rev: Option<u64>,
}

impl HumfolioError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            related_event_ids: Vec::new(),
            expected_rev: None,
            actual_rev: None,
        }
    }

    pub fn with_events(mut self, ids: Vec<String>) -> Self {
        self.related_event_ids = ids;
        self
    }

    pub fn stale_rev(expected: u64, actual: u64) -> Self {
        Self {
            code: ErrorCode::StaleRev,
            message: format!("stale baseRev: expected {expected}, actual {actual}"),
            related_event_ids: Vec::new(),
            expected_rev: Some(expected),
            actual_rev: Some(actual),
        }
    }
}

pub type Result<T> = std::result::Result<T, HumfolioError>;
