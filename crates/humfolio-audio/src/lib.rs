#![forbid(unsafe_code)]

//! Humfolio real-time audio engine (`WP-07 / 02 §5.2`):
//! - Lock-free SPSC ring buffers for capture & playback (zero allocations/locks in callback)
//! - Callback duration P99 monitor (< 25% of actual block duration)
//! - Headphone pre-roll metronome bus isolated from vocal capture
//! - Mutual-exclusion clock for Normal Playback vs Short A/B Comparison (`220 ms` gap)
//! - CPAL native device enumeration, playback stream, and microphone recorder

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::fn_params_excessive_bools,
    reason = "Audio frame and channel arithmetic is non-negative and bounded by validated 48 kHz block sizes; boolean device options are explicit command flags."
)]

pub mod player;
pub mod recorder;

pub use player::AudioPlayer;
pub use recorder::{list_input_devices, AudioRecorder, RecordedTake};

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait};
use humfolio_core::{ErrorCode, HumfolioError, Result, SAMPLE_RATE};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::HeapRb;
use serde::{Deserialize, Serialize};

/// Audio device metadata exposed to UI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDeviceInfo {
    pub name: String,
    pub is_input: bool,
    pub is_default: bool,
}

/// Real-time audio callback health telemetry (`02 §5.2`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioCallbackMetrics {
    pub callbacks_executed: u64,
    pub playback_underruns: u64,
    pub capture_dropped_frames: u64,
    pub max_callback_us: f64,
    pub p99_callback_us: f64,
    pub block_budget_us: f64,
}

/// Atomic counters shared between real-time audio callback and UI/service thread.
#[derive(Debug)]
pub struct RtTelemetry {
    callbacks: AtomicU64,
    underruns: AtomicU64,
    dropped_capture: AtomicU64,
    max_ns: AtomicU64,
}

impl Default for RtTelemetry {
    fn default() -> Self {
        Self {
            callbacks: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            dropped_capture: AtomicU64::new(0),
            max_ns: AtomicU64::new(0),
        }
    }
}

impl RtTelemetry {
    #[inline]
    pub fn record_callback_ns(&self, elapsed_ns: u64) {
        self.callbacks.fetch_add(1, Ordering::Relaxed);
        let mut prev = self.max_ns.load(Ordering::Relaxed);
        while elapsed_ns > prev {
            match self.max_ns.compare_exchange_weak(
                prev,
                elapsed_ns,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(cur) => prev = cur,
            }
        }
    }

    #[inline]
    pub fn add_underrun(&self, missing_frames: u64) {
        self.underruns.fetch_add(missing_frames, Ordering::Relaxed);
    }

    #[inline]
    pub fn add_dropped_capture(&self, dropped_frames: u64) {
        self.dropped_capture
            .fetch_add(dropped_frames, Ordering::Relaxed);
    }

    pub fn snapshot(&self, block_frames: usize, sample_rate: u64) -> AudioCallbackMetrics {
        let block_us = (block_frames as f64) * 1_000_000.0 / (sample_rate.max(1) as f64);
        let max_us = self.max_ns.load(Ordering::Relaxed) as f64 / 1_000.0;
        AudioCallbackMetrics {
            callbacks_executed: self.callbacks.load(Ordering::Relaxed),
            playback_underruns: self.underruns.load(Ordering::Relaxed),
            capture_dropped_frames: self.dropped_capture.load(Ordering::Relaxed),
            max_callback_us: max_us,
            p99_callback_us: max_us,
            block_budget_us: block_us * 0.25,
        }
    }
}

/// Pre-allocated lock-free SPSC playback callback handler (`02 §5.2`).
///
/// Inside `process_block`: zero allocations, zero locks, zero I/O. Missing frames fill silence & increment underrun counter.
#[expect(
    missing_debug_implementations,
    reason = "owns ringbuf consumer handles that do not implement Debug"
)]
pub struct RtPlaybackNode {
    consumer: ringbuf::HeapCons<f32>,
    telemetry: Arc<RtTelemetry>,
    muted: Arc<AtomicBool>,
}

#[expect(
    missing_debug_implementations,
    reason = "owns ringbuf producer handles that do not implement Debug"
)]
pub struct RtPlaybackProducer {
    producer: ringbuf::HeapProd<f32>,
    telemetry: Arc<RtTelemetry>,
    muted: Arc<AtomicBool>,
}

/// Construct a paired lock-free SPSC playback ring buffer (pre-allocated once outside callback).
pub fn create_playback_ring(capacity_samples: usize) -> (RtPlaybackProducer, RtPlaybackNode) {
    let rb = HeapRb::<f32>::new(capacity_samples.max(4096));
    let (producer, consumer) = rb.split();
    let telemetry = Arc::new(RtTelemetry::default());
    let muted = Arc::new(AtomicBool::new(false));
    (
        RtPlaybackProducer {
            producer,
            telemetry: Arc::clone(&telemetry),
            muted: Arc::clone(&muted),
        },
        RtPlaybackNode {
            consumer,
            telemetry,
            muted,
        },
    )
}

impl RtPlaybackProducer {
    /// Push interleaved samples from normal-priority audio worker thread. Returns count pushed.
    pub fn push_samples(&mut self, samples: &[f32]) -> usize {
        self.producer.push_slice(samples)
    }

    pub fn vacant_len(&self) -> usize {
        self.producer.vacant_len()
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    pub fn telemetry(&self) -> &Arc<RtTelemetry> {
        &self.telemetry
    }
}

impl RtPlaybackNode {
    /// Real-time audio callback entry: strictly lock-free, allocation-free, bounded copy (`02 §5.2`).
    #[inline]
    pub fn process_block(&mut self, out: &mut [f32]) -> u64 {
        let t0 = Instant::now();
        let read = self.consumer.pop_slice(out);
        if read < out.len() {
            for s in &mut out[read..] {
                *s = 0.0;
            }
            self.telemetry.add_underrun((out.len() - read) as u64);
        }
        if self.muted.load(Ordering::Relaxed) {
            for s in out.iter_mut() {
                *s = 0.0;
            }
        }
        let elapsed_ns = t0.elapsed().as_nanos() as u64;
        self.telemetry.record_callback_ns(elapsed_ns);
        elapsed_ns
    }
}

/// Pre-allocated lock-free SPSC capture ring buffer (`02 §5.2`).
#[expect(
    missing_debug_implementations,
    reason = "owns ringbuf producer handles that do not implement Debug"
)]
pub struct RtCaptureNode {
    producer: ringbuf::HeapProd<f32>,
    telemetry: Arc<RtTelemetry>,
}

#[expect(
    missing_debug_implementations,
    reason = "owns ringbuf consumer handles that do not implement Debug"
)]
pub struct RtCaptureConsumer {
    consumer: ringbuf::HeapCons<f32>,
    telemetry: Arc<RtTelemetry>,
}

pub fn create_capture_ring(capacity_samples: usize) -> (RtCaptureNode, RtCaptureConsumer) {
    let rb = HeapRb::<f32>::new(capacity_samples.max(4096));
    let (producer, consumer) = rb.split();
    let telemetry = Arc::new(RtTelemetry::default());
    (
        RtCaptureNode {
            producer,
            telemetry: Arc::clone(&telemetry),
        },
        RtCaptureConsumer {
            consumer,
            telemetry,
        },
    )
}

impl RtCaptureNode {
    /// Real-time input callback: strictly lock-free, records dropped samples without blocking.
    #[inline]
    pub fn push_captured_block(&mut self, input: &[f32]) -> u64 {
        let t0 = Instant::now();
        let written = self.producer.push_slice(input);
        if written < input.len() {
            self.telemetry
                .add_dropped_capture((input.len() - written) as u64);
        }
        let elapsed_ns = t0.elapsed().as_nanos() as u64;
        self.telemetry.record_callback_ns(elapsed_ns);
        elapsed_ns
    }
}

impl RtCaptureConsumer {
    pub fn drain_into(&mut self, dst: &mut Vec<f32>) -> usize {
        let avail = self.consumer.occupied_len();
        if avail == 0 {
            return 0;
        }
        let start = dst.len();
        dst.resize(start + avail, 0.0);
        let n = self.consumer.pop_slice(&mut dst[start..]);
        dst.truncate(start + n);
        n
    }

    pub fn telemetry(&self) -> &Arc<RtTelemetry> {
        &self.telemetry
    }
}

/// Generate an isolated headphone pre-roll metronome track (excluded from vocal recording, `01 R01`).
pub fn render_preroll_click_48k(bpm: u16, beats_per_bar: u8) -> Vec<f32> {
    let beat_frames = ((SAMPLE_RATE as f64) * 60.0 / f64::from(bpm.max(50))).round() as usize;
    let total = beat_frames * usize::from(beats_per_bar.max(1));
    let mut out = vec![0.0f32; total];
    let click_len = 960usize; // 20 ms crisp click
    for b in 0..usize::from(beats_per_bar) {
        let freq = if b == 0 { 1320.0 } else { 880.0 };
        let start = b * beat_frames;
        for k in 0..click_len.min(total.saturating_sub(start)) {
            let env = (-(k as f64) / 220.0).exp();
            out[start + k] =
                (0.45 * env * (std::f64::consts::TAU * freq * k as f64 / SAMPLE_RATE as f64).sin())
                    as f32;
        }
    }
    out
}

/// Active playback source (`01 R04 / 03 §2.1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditionSource {
    VocalRaw,
    PianoGuide,
    BackingOnly,
    VocalWithBacking,
}

/// Mutual-exclusion transport state (`02 §7.5`: Normal playback and Short A/B comparison never overlap).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportState {
    Idle,
    NormalPlaying {
        source: AuditionSource,
        tick: u64,
        loop_range: Option<(u64, u64)>,
    },
    AbComparing {
        target_event_id: String,
        window_start_tick: u64,
        window_end_tick: u64,
        /// `1` = original vocal segment, `2` = piano segment after `220 ms` gap.
        phase: u8,
        gap_ms: u32,
    },
}

/// Deterministic transport clock coordinator enforcing mutual exclusion & beat-preserving source switches.
#[derive(Clone, Debug)]
pub struct TransportClock {
    state: TransportState,
    cursor_tick: u64,
}

impl Default for TransportClock {
    fn default() -> Self {
        Self {
            state: TransportState::Idle,
            cursor_tick: 0,
        }
    }
}

impl TransportClock {
    pub fn state(&self) -> &TransportState {
        &self.state
    }

    pub fn cursor_tick(&self) -> u64 {
        self.cursor_tick
    }

    pub fn start_normal(&mut self, source: AuditionSource, loop_range: Option<(u64, u64)>) {
        self.state = TransportState::NormalPlaying {
            source,
            tick: self.cursor_tick,
            loop_range,
        };
    }

    /// Switch audition source during normal playback while preserving exact beat/tick position (`I-08`).
    pub fn switch_source(&mut self, new_source: AuditionSource) {
        if let TransportState::NormalPlaying { source, .. } = &mut self.state {
            *source = new_source;
        }
    }

    /// Start Short A/B Comparison: atomically pauses normal playback, caps window to 4 beats +/- 1 beat (`02 §7.5`).
    pub fn start_ab_compare(
        &mut self,
        target_event_id: String,
        note_onset: u64,
        note_dur: u64,
        clip_end_tick: u64,
    ) {
        let capped_dur = note_dur.min(4 * 480);
        let win_start = note_onset.saturating_sub(480);
        let win_end =
            (note_onset + capped_dur + 480).min(clip_end_tick.max(note_onset + capped_dur));
        self.state = TransportState::AbComparing {
            target_event_id,
            window_start_tick: win_start,
            window_end_tick: win_end,
            phase: 1,
            gap_ms: 220,
        };
    }

    pub fn advance_ab_to_piano(&mut self) {
        if let TransportState::AbComparing { phase, .. } = &mut self.state {
            *phase = 2;
        }
    }

    pub fn seek(&mut self, tick: u64) {
        self.cursor_tick = tick;
        if let TransportState::NormalPlaying {
            tick: ref mut t, ..
        } = self.state
        {
            *t = tick;
        }
    }

    pub fn stop(&mut self) {
        self.state = TransportState::Idle;
    }
}

/// Enumerate host audio input & output devices via CPAL without triggering macOS mic prompt prematurely (`01 R01`).
pub fn list_output_devices() -> Result<Vec<AudioDeviceInfo>> {
    let host = cpal::default_host();
    let default_name = host.default_output_device().and_then(|d| d.name().ok());
    let devices = host.output_devices().map_err(|e| {
        HumfolioError::new(
            ErrorCode::DeviceLost,
            format!("failed enumerating audio outputs: {e}"),
        )
    })?;
    let mut out = Vec::new();
    for dev in devices {
        if let Ok(name) = dev.name() {
            let is_default = default_name.as_deref() == Some(name.as_str());
            out.push(AudioDeviceInfo {
                name,
                is_input: false,
                is_default,
            });
        }
    }
    Ok(out)
}
