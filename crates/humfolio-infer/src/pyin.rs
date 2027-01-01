#![forbid(unsafe_code)]

//! Zero-phase vocal bandpass pre-filtering and multi-candidate pYIN + Viterbi HMM pitch decoding.
//!
//! Eliminates single-frame octave-up (loud 2nd/3rd harmonic) and octave-down (subharmonic / 50 Hz hum)
//! glitches while remaining 100% pure Rust, deterministic, and offline.

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "16 kHz frame indices and lag bounds are small non-negative quantities."
)]

use std::f64::consts::{PI, SQRT_2};
use std::sync::atomic::{AtomicBool, Ordering};

use humfolio_core::{ErrorCode, HumfolioError, Result};

use crate::TranscriptionSensitivity;

pub(crate) const FS: usize = 16_000;
pub(crate) const HOP: usize = 160; // 10 ms
pub(crate) const WIN: usize = 640; // 40 ms
pub(crate) const MIN_LAG: usize = 16; // 1000 Hz (~B5)
pub(crate) const MAX_LAG: usize = 250; // 64 Hz (~C2; strictly above 50 Hz AC mains hum)

#[derive(Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Biquad {
    fn highpass(fc_hz: f64, fs_hz: f64) -> Self {
        let w0 = 2.0 * PI * fc_hz / fs_hz;
        let alpha = w0.sin() / SQRT_2;
        let c = w0.cos();
        let a0 = 1.0 + alpha;
        Self {
            b0: (1.0 + c) * 0.5 / a0,
            b1: -(1.0 + c) / a0,
            b2: (1.0 + c) * 0.5 / a0,
            a1: -2.0 * c / a0,
            a2: (1.0 - alpha) / a0,
        }
    }

    fn lowpass(fc_hz: f64, fs_hz: f64) -> Self {
        let w0 = 2.0 * PI * fc_hz / fs_hz;
        let alpha = w0.sin() / SQRT_2;
        let c = w0.cos();
        let a0 = 1.0 + alpha;
        Self {
            b0: (1.0 - c) * 0.5 / a0,
            b1: (1.0 - c) / a0,
            b2: (1.0 - c) * 0.5 / a0,
            a1: -2.0 * c / a0,
            a2: (1.0 - alpha) / a0,
        }
    }

    fn run_pass(self, input: &[f32]) -> Vec<f32> {
        let mut out = vec![0.0f32; input.len()];
        let (mut x1, mut x2, mut y1, mut y2) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for (dst, &sample) in out.iter_mut().zip(input.iter()) {
            let x0 = f64::from(sample);
            let y0 = self.b0 * x0 + self.b1 * x1 + self.b2 * x2 - self.a1 * y1 - self.a2 * y2;
            *dst = y0 as f32;
            x2 = x1;
            x1 = x0;
            y2 = y1;
            y1 = y0;
        }
        out
    }

    /// Forward-backward filtering for zero phase distortion (zero onset timing shift, `I-02`).
    fn filter_zero_phase(self, input: &[f32]) -> Vec<f32> {
        if input.len() < 32 {
            return input.to_vec();
        }
        let mut fwd = self.run_pass(input);
        fwd.reverse();
        let mut bwd = self.run_pass(&fwd);
        bwd.reverse();
        bwd
    }
}

/// Zero-phase 72 Hz–2600 Hz vocal bandpass filter removing 50/60 Hz hum, rumble, and hiss.
pub(crate) fn filter_vocal_band(mono_16k: &[f32]) -> Vec<f32> {
    if mono_16k.len() < 64 {
        return mono_16k.to_vec();
    }
    let hp = Biquad::highpass(72.0, FS as f64).filter_zero_phase(mono_16k);
    Biquad::lowpass(2600.0, FS as f64).filter_zero_phase(&hp)
}

pub(crate) fn window_rms(window: &[f32]) -> f32 {
    (window[..WIN]
        .iter()
        .map(|&s| f64::from(s).powi(2))
        .sum::<f64>()
        / WIN as f64)
        .sqrt() as f32
}

pub(crate) fn hz_to_midi(hz: f32) -> f32 {
    69.0 + 12.0 * (hz / 440.0).log2()
}

pub(crate) fn midi_to_hz(midi: f32) -> f32 {
    440.0 * 2.0f32.powf((midi - 69.0) / 12.0)
}

fn parabolic_min(cmndf: &[f32; MAX_LAG + 1], i: usize) -> (f32, f32) {
    let y0 = cmndf[i - 1];
    let y1 = cmndf[i];
    let y2 = cmndf[i + 1];
    let denom = 2.0 * (2.0 * y1 - y2 - y0);
    if denom.abs() > 1e-6 {
        let offset = ((y2 - y0) / denom).clamp(-0.5, 0.5);
        let curvature = y0 + y2 - 2.0 * y1;
        let val = if curvature > 0.0 {
            (y1 - (y0 - y2).powi(2) / (8.0 * curvature)).max(0.0)
        } else {
            y1
        };
        (i as f32 + offset, val)
    } else {
        (i as f32, y1)
    }
}

fn local_min_around(cmndf: &[f32; MAX_LAG + 1], center: usize) -> f32 {
    let lo = center.saturating_sub(1).max(MIN_LAG);
    let hi = (center + 1).min(MAX_LAG);
    let mut m = f32::INFINITY;
    for i in lo..=hi {
        let v = if i < MAX_LAG && cmndf[i] <= cmndf[i - 1] && cmndf[i] <= cmndf[i + 1] {
            parabolic_min(cmndf, i).1
        } else {
            cmndf[i]
        };
        m = m.min(v);
    }
    m
}

/// Extract top harmonic-coherent pitch candidates `(emit_cost, midi_pitch)` for one 40 ms window.
pub(crate) fn extract_frame_candidates(
    window: &[f32],
    sensitivity: TranscriptionSensitivity,
) -> Vec<(f32, f32)> {
    if window.len() < WIN + MAX_LAG {
        return Vec::new();
    }
    let mut cmndf = [1.0f32; MAX_LAG + 1];
    let mut running_sum = 0.0f32;
    for lag in 1..=MAX_LAG {
        let mut diff = 0.0f32;
        for j in 0..WIN {
            let d = window[j] - window[j + lag];
            diff += d * d;
        }
        running_sum += diff;
        if running_sum > f32::EPSILON {
            cmndf[lag] = diff * (lag as f32) / running_sum;
        }
    }

    let cand_thresh = (sensitivity.yin_threshold() * 1.9).clamp(0.28, 0.42);
    let mut dips: Vec<(usize, f32, f32)> = Vec::new();
    let mut global_min_lag = 0usize;
    let mut global_min_val = f32::INFINITY;

    for lag in MIN_LAG..MAX_LAG {
        let v = cmndf[lag];
        if v < global_min_val {
            global_min_val = v;
            global_min_lag = lag;
        }
        if v < cand_thresh && v <= cmndf[lag - 1] && v < cmndf[lag + 1] {
            let (rlag, rval) = parabolic_min(&cmndf, lag);
            dips.push((lag, rlag, rval));
        }
    }
    if dips.is_empty()
        && global_min_lag > MIN_LAG
        && global_min_lag + 1 < MAX_LAG
        && global_min_val < cand_thresh * 1.15
    {
        let (rlag, rval) = parabolic_min(&cmndf, global_min_lag);
        dips.push((global_min_lag, rlag, rval));
    }

    let mut scored: Vec<(f32, f32)> = Vec::with_capacity(dips.len());
    for (lag, rlag, val) in dips {
        let mut sub_pen = 0.0f32;
        // Penalize octave-down subharmonic when lag/2 already shows strong periodicity.
        // Thresholds are strictly disjoint from `harm_pen` below so `lag` and `2*lag`
        // can never mutually cancel each other into an unvoiced gap.
        let half = lag / 2;
        if half > MIN_LAG {
            let half_min = local_min_around(&cmndf, half);
            if half_min < 0.08 && val + 0.001 >= half_min * 0.42 {
                sub_pen += 2.4;
            } else if half_min < 0.16 && val >= half_min * 0.55 {
                sub_pen += 1.1;
            }
        }
        // Penalize 12th-down subharmonic when lag/3 already shows strong periodicity
        let third = lag / 3;
        if third > MIN_LAG {
            let third_min = local_min_around(&cmndf, third);
            if third_min < 0.08 && val + 0.001 >= third_min * 0.40 {
                sub_pen += 2.6;
            }
        }

        // Penalize octave-up / 12th-up harmonic ONLY when 2*lag or 3*lag is dramatically deeper
        let mut harm_pen = 0.0f32;
        let dbl = lag * 2;
        if dbl + 1 < MAX_LAG {
            let dbl_min = local_min_around(&cmndf, dbl);
            if dbl_min + 0.020 < val && dbl_min < val * 0.40 {
                harm_pen += 2.6;
            }
        }
        let tri = lag * 3;
        if tri + 1 < MAX_LAG {
            let tri_min = local_min_around(&cmndf, tri);
            if tri_min + 0.020 < val && tri_min < val * 0.35 {
                harm_pen += 2.6;
            }
        }

        let emit_cost = val * 14.0 + sub_pen + harm_pen;
        let midi = hz_to_midi(FS as f32 / rlag);
        scored.push((emit_cost, midi));
    }

    scored.sort_by(|a, b| a.0.total_cmp(&b.0));
    // A lower minimum at an integer multiple is often just a better
    // integer approximation. Rank with the spectrum before pruning.

    scored
}

/// Single-frame best pitch helper used by calibration `self_check`.
pub(crate) fn single_frame_f0_hz(
    window: &[f32],
    sensitivity: TranscriptionSensitivity,
) -> Option<f32> {
    if window_rms(window) < 1e-5 {
        return None;
    }
    let cands = extract_frame_candidates(window, sensitivity);
    let (cost, midi) = cands.first().copied()?;
    if cost < sensitivity.yin_threshold() * 14.5 {
        Some(midi_to_hz(midi))
    } else {
        None
    }
}

/// Decoded frame-by-frame pitch track (`frame_midi`, `frame_f0_hz`, `frame_rms`).
pub(crate) struct TrackedPitch {
    pub frame_midi: Vec<Option<f32>>,
    pub frame_f0_hz: Vec<f32>,
    pub frame_rms: Vec<f32>,
    pub flux: Vec<f32>,
}

/// Run bandpass filter + multi-candidate YIN + Viterbi HMM decoding across `mono_16k`.
pub(crate) fn track_pitch_viterbi(
    mono_16k: &[f32],
    sensitivity: TranscriptionSensitivity,
    cancel: &AtomicBool,
) -> Result<TrackedPitch> {
    if mono_16k.len() < WIN + MAX_LAG {
        return Err(HumfolioError::new(
            ErrorCode::NoVoice,
            "audio too short for pitch analysis",
        ));
    }
    let filtered = filter_vocal_band(mono_16k);
    let windows = filtered.windows(WIN + MAX_LAG).step_by(HOP);
    let mut frame_rms = Vec::new();
    for w in windows.clone() {
        if cancel.load(Ordering::Relaxed) {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "transcription cancelled",
            ));
        }
        frame_rms.push(window_rms(w));
    }

    let n_frames = frame_rms.len();
    if n_frames == 0 {
        return Err(HumfolioError::new(
            ErrorCode::NoVoice,
            "audio too short for pitch analysis",
        ));
    }

    // Adaptive voicing energy floor (robust to loud transients and quiet singing)
    let mut levels = frame_rms.clone();
    let rank = (levels.len() * 9 / 10).min(levels.len() - 1);
    let reference = *levels.select_nth_unstable_by(rank, f32::total_cmp).1;
    let gate = sensitivity
        .rms_gate()
        .min(reference * 0.15)
        .max(reference * 0.04)
        .max(0.0002);

    let mut per_frame_cands: Vec<Vec<(f32, f32)>> = Vec::with_capacity(n_frames);
    let mut spectrum = crate::spectrum::Spectrum::new();
    let mut flux = Vec::with_capacity(n_frames);
    for (w, &rms) in windows.zip(&frame_rms) {
        if cancel.load(Ordering::Relaxed) {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "transcription cancelled",
            ));
        }
        flux.push(spectrum.observe(w));
        if rms >= gate {
            let mut candidates = extract_frame_candidates(w, sensitivity);
            for (cost, midi) in &mut candidates {
                *cost += 1.5 * (0.65 - spectrum.support(midi_to_hz(*midi))).max(0.);
            }
            candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
            candidates.truncate(6);
            per_frame_cands.push(candidates);
        } else {
            per_frame_cands.push(Vec::new());
        }
    }

    // Global Viterbi HMM decoding across voiced pitch candidates + Unvoiced state
    let unvoiced_emit = sensitivity.yin_threshold() * 14.5;
    let mut dp_prev: Vec<(f32, Option<f32>)> = vec![(0.0, None)];
    let mut back_states: Vec<Vec<Option<f32>>> = Vec::with_capacity(n_frames);
    let mut back_ptrs: Vec<Vec<usize>> = Vec::with_capacity(n_frames);

    for (fi, cands) in per_frame_cands.iter().enumerate() {
        let mut cur_states: Vec<(f32, Option<f32>)> = Vec::with_capacity(cands.len() + 1);
        for &(cost, midi) in cands {
            cur_states.push((cost, Some(midi)));
        }
        cur_states.push((unvoiced_emit, None));

        let r_prev = if fi > 0 { frame_rms[fi - 1] } else { 0.0 };
        let r_cur = frame_rms[fi];
        let low_energy = r_prev.min(r_cur) < reference * 0.20;

        let mut dp_cur: Vec<(f32, Option<f32>)> = Vec::with_capacity(cur_states.len());
        let mut bp: Vec<usize> = Vec::with_capacity(cur_states.len());

        for &(emit_c, m_cur) in &cur_states {
            let mut best_c = f32::INFINITY;
            let mut best_p = 0usize;
            for (pi, &(prev_c, m_prev)) in dp_prev.iter().enumerate() {
                let tr = match (m_prev, m_cur) {
                    (None, None) => 0.0,
                    (None, Some(_)) | (Some(_), None) => {
                        if low_energy {
                            0.22
                        } else {
                            0.85
                        }
                    }
                    (Some(a), Some(b)) => {
                        let d = (b - a).abs();
                        if d <= 1.2 {
                            0.12 * d * d
                        } else if d <= 5.5 {
                            0.40 + 0.20 * d
                        } else if (d - 12.0).abs() <= 1.5 {
                            if low_energy {
                                1.6
                            } else {
                                6.0
                            }
                        } else {
                            1.4 + 0.22 * d
                        }
                    }
                };
                let total = prev_c + tr + emit_c;
                if total < best_c {
                    best_c = total;
                    best_p = pi;
                }
            }
            dp_cur.push((best_c, m_cur));
            bp.push(best_p);
        }

        back_states.push(cur_states.into_iter().map(|(_, m)| m).collect());
        back_ptrs.push(bp);
        dp_prev = dp_cur;
    }

    let mut frame_midi = vec![None; n_frames];
    let mut best_idx = dp_prev
        .iter()
        .enumerate()
        .min_by(|a, b| a.1 .0.total_cmp(&b.1 .0))
        .map_or(0, |(i, _)| i);
    for fi in (0..n_frames).rev() {
        frame_midi[fi] = back_states[fi][best_idx];
        best_idx = back_ptrs[fi][best_idx];
    }

    let frame_f0_hz = frame_midi
        .iter()
        .map(|m| m.map_or(0.0, midi_to_hz))
        .collect();

    Ok(TrackedPitch {
        frame_midi,
        frame_f0_hz,
        frame_rms,
        flux,
    })
}
