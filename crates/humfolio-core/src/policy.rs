//! Compile-time policy. Change the revision when promoting a scored candidate.
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PolicyProfile {
    pub revision: &'static str,
    pub yin_thresholds: [f32; 3],
    pub spectral_flux: f32,
    pub quantize_sync_cost: f64,
    pub anchor_change_ms: u64,
    pub meter_contrast: f64,
    pub split_gain: f64,
    pub masking_distance: u8,
}

pub const POLICY: PolicyProfile = PolicyProfile {
    revision: "hl-1",
    yin_thresholds: [0.14, 0.18, 0.24],
    spectral_flux: 0.24,
    quantize_sync_cost: 0.12,
    anchor_change_ms: 16,
    meter_contrast: 0.125,
    split_gain: 0.30,
    masking_distance: 2,
};
