#![forbid(unsafe_code)]

//! Real CPAL microphone capture stream backed by lock-free SPSC ring buffer (`WP-07 / 01 R01 / 02 §7.1`).
//!
//! - Input permission is triggered ONLY when `AudioRecorder::start` is explicitly invoked by user action.
//! - Stop drains tail blocks and immediately drops the CPAL input stream.
//! - Stream interruption preserves all captured blocks and signals `stream_interrupted` for device rebuild (`DEVICE_LOST`).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use humfolio_core::{ErrorCode, HumfolioError, Result, SAMPLE_RATE};
use ringbuf::traits::Producer;

use crate::{create_capture_ring, AudioCallbackMetrics, AudioDeviceInfo, RtCaptureNode};

struct InputCallback {
    node: RtCaptureNode,
    channels: usize,
    scratch: Vec<f32>,
}

impl InputCallback {
    fn capture<T: Copy>(&mut self, input: &[T], convert: impl Fn(T) -> f32) {
        let now = Instant::now();
        let mut written = 0;
        for chunk in input.chunks(self.scratch.len()) {
            let buf = &mut self.scratch[..chunk.len()];
            for (s, &value) in buf.iter_mut().zip(chunk) {
                *s = convert(value);
            }
            written += self.node.producer.push_slice(buf);
        }
        if written < input.len() {
            self.node
                .telemetry
                .add_dropped_capture(((input.len() - written) / self.channels) as u64);
        }
        self.node
            .telemetry
            .record_block(now.elapsed().as_nanos() as u64, input.len() / self.channels);
    }
}

fn convert_frames(frames: u64, from: u64, to: u64) -> u64 {
    (frames * to + from / 2) / from
}

fn capture_limit(downbeat: u64, rate: u64, channels: usize) -> usize {
    (downbeat + 120 * rate) as usize * channels
}

/// Completed microphone capture normalized to `48 kHz` (`I-02`).
#[derive(Clone, Debug)]
pub struct RecordedTake {
    pub pcm_48k: Vec<f32>,
    pub channels: u16,
    pub native_sample_rate: u64,
    pub frame_count: u64,
    /// First musical frame within the complete 48 kHz take, including optional pre-roll.
    pub downbeat_frame: u64,
    pub peak_rms: f32,
    pub device_name: String,
    pub dropped_samples: u64,
    pub stream_interrupted: bool,
    pub stream_error: Option<String>,
}

/// Active microphone recorder handle. Dropping releases the OS audio device immediately (`01 R01`).
#[expect(
    missing_debug_implementations,
    reason = "owns a platform CPAL stream that intentionally does not implement Debug"
)]
pub struct AudioRecorder {
    _stream: Option<Stream>,
    drainer: Option<JoinHandle<()>>,
    stop_flag: Arc<AtomicBool>,
    stream_lost: Arc<AtomicBool>,
    stream_error: Arc<Mutex<Option<String>>>,
    live_rms_bits: Arc<AtomicU32>,
    max_rms_bits: Arc<AtomicU32>,
    captured_frames: Arc<AtomicU64>,
    downbeat: Arc<AtomicU64>,
    live_peaks: Arc<Mutex<VecDeque<(f32, f32)>>>,
    captured: Arc<Mutex<Vec<f32>>>,
    device_name: String,
    native_sr: u64,
    channels: u16,
    started_at: Instant,
    dropped_counter: Arc<crate::RtTelemetry>,
}

/// List available OS audio input devices (call only when entering recording UI to avoid premature mic prompts).
pub fn list_input_devices() -> Result<Vec<AudioDeviceInfo>> {
    let host = cpal::default_host();
    let default_name = host.default_input_device().and_then(|d| d.name().ok());
    let devices = host.input_devices().map_err(|e| {
        HumfolioError::new(
            ErrorCode::MicDenied,
            format!("cannot access audio input devices: {e}"),
        )
    })?;
    let mut out = Vec::new();
    for dev in devices {
        if let Ok(name) = dev.name() {
            let is_default = default_name.as_deref() == Some(name.as_str());
            out.push(AudioDeviceInfo {
                name,
                is_input: true,
                is_default,
            });
        }
    }
    Ok(out)
}

impl AudioRecorder {
    /// Start capturing from native audio input (`device_name = None` picks default mic).
    pub fn start(device_name: Option<&str>) -> Result<Self> {
        let host = cpal::default_host();
        let device = match device_name {
            Some(target) => host
                .input_devices()
                .map_err(|e| {
                    HumfolioError::new(ErrorCode::MicDenied, format!("input_devices failed: {e}"))
                })?
                .find(|d| d.name().ok().as_deref() == Some(target))
                .ok_or_else(|| {
                    HumfolioError::new(
                        ErrorCode::DeviceLost,
                        format!("input device '{target}' not found"),
                    )
                })?,
            None => host.default_input_device().ok_or_else(|| {
                HumfolioError::new(
                    ErrorCode::MicDenied,
                    "no microphone available or microphone permission denied",
                )
            })?,
        };

        let device_name = device.name().unwrap_or_else(|_| "Microphone".to_string());
        let supported = device.default_input_config().map_err(|e| {
            HumfolioError::new(
                ErrorCode::MicDenied,
                format!("microphone configuration rejected: {e}"),
            )
        })?;
        let native_sr = u64::from(supported.sample_rate().0);
        let channels = supported.channels();
        let ch_usize = usize::from(channels.max(1));
        let sample_fmt = supported.sample_format();
        let config: StreamConfig = supported.into();

        // Pre-allocate ~500 ms capture ring buffer (`02 §5.2`)
        let cap_samples = ((native_sr as usize * ch_usize) / 2).max(16_384);
        let (rt_cap, mut consumer) = create_capture_ring(cap_samples);
        let dropped_counter = Arc::clone(consumer.telemetry());

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stream_lost = Arc::new(AtomicBool::new(false));
        let stream_error = Arc::new(Mutex::new(None::<String>));
        let live_rms_bits = Arc::new(AtomicU32::new(0));
        let max_rms_bits = Arc::new(AtomicU32::new(0));
        let captured_frames = Arc::new(AtomicU64::new(0));
        let live_peaks = Arc::new(Mutex::new(VecDeque::<(f32, f32)>::with_capacity(96)));
        let captured = Arc::new(Mutex::new(Vec::<f32>::with_capacity(
            native_sr as usize * ch_usize * 10,
        )));

        let d_stop = Arc::clone(&stop_flag);
        let d_buf = Arc::clone(&captured);
        let d_rms = Arc::clone(&live_rms_bits);
        let d_max_rms = Arc::clone(&max_rms_bits);
        let d_frames = Arc::clone(&captured_frames);
        let d_peaks = Arc::clone(&live_peaks);
        let downbeat = Arc::new(AtomicU64::new(0));
        let d_downbeat = Arc::clone(&downbeat);
        let peak_bin_samples = ((native_sr as usize * ch_usize) / 12).max(ch_usize * 512);

        let drainer = thread::spawn(move || {
            let mut local = Vec::with_capacity(4096);
            let mut bin_lo = 0.0f32;
            let mut bin_hi = 0.0f32;
            let mut bin_count = 0usize;
            loop {
                local.clear();
                let n = consumer.drain_into(&mut local);
                if n > 0 {
                    let rms = (local
                        .iter()
                        .map(|&s| f64::from(s) * f64::from(s))
                        .sum::<f64>()
                        / n as f64)
                        .sqrt() as f32;
                    d_rms.store(rms.to_bits(), Ordering::Relaxed);
                    let prev_max = f32::from_bits(d_max_rms.load(Ordering::Relaxed));
                    if rms > prev_max {
                        d_max_rms.store(rms.to_bits(), Ordering::Relaxed);
                    }
                    for &s in &local[..n] {
                        if s < bin_lo {
                            bin_lo = s;
                        }
                        if s > bin_hi {
                            bin_hi = s;
                        }
                        bin_count += 1;
                        if bin_count >= peak_bin_samples {
                            if let Ok(mut peaks) = d_peaks.lock() {
                                if peaks.len() >= 90 {
                                    peaks.pop_front();
                                }
                                peaks.push_back((bin_lo, bin_hi));
                            }
                            bin_lo = 0.0;
                            bin_hi = 0.0;
                            bin_count = 0;
                        }
                    }
                    if let Ok(mut guard) = d_buf.lock() {
                        let max_samples =
                            capture_limit(d_downbeat.load(Ordering::Relaxed), native_sr, ch_usize);
                        let rem = max_samples.saturating_sub(guard.len());
                        if rem > 0 {
                            guard.extend_from_slice(&local[..n.min(rem)]);
                            d_frames.store((guard.len() / ch_usize) as u64, Ordering::Relaxed);
                        }
                    }
                } else if d_stop.load(Ordering::Relaxed) {
                    if bin_count > 0 {
                        if let Ok(mut peaks) = d_peaks.lock() {
                            if peaks.len() >= 90 {
                                peaks.pop_front();
                            }
                            peaks.push_back((bin_lo, bin_hi));
                        }
                    }
                    break;
                } else {
                    thread::sleep(Duration::from_millis(5));
                }
            }
        });

        let err_lost = Arc::clone(&stream_lost);
        let err_msg = Arc::clone(&stream_error);
        let err_cb = move |err: cpal::StreamError| {
            if let Ok(mut g) = err_msg.lock() {
                *g = Some(err.to_string());
            }
            err_lost.store(true, Ordering::Relaxed);
        };

        let mut callback = InputCallback {
            node: rt_cap,
            channels: ch_usize,
            scratch: vec![0.; 1024 * ch_usize],
        };
        let stream = match sample_fmt {
            SampleFormat::F32 => device.build_input_stream(
                &config,
                move |data: &[f32], _| callback.capture(data, |s| s),
                err_cb,
                None,
            ),
            SampleFormat::I16 => device.build_input_stream(
                &config,
                move |data: &[i16], _| callback.capture(data, |s| f32::from(s) / 32768.),
                err_cb,
                None,
            ),
            SampleFormat::I32 => device.build_input_stream(
                &config,
                move |data: &[i32], _| {
                    callback.capture(data, |s| (f64::from(s) / 2_147_483_648.) as f32)
                },
                err_cb,
                None,
            ),
            SampleFormat::U16 => device.build_input_stream(
                &config,
                move |data: &[u16], _| callback.capture(data, |s| f32::from(s) / 32767.5 - 1.),
                err_cb,
                None,
            ),
            other => {
                stop_flag.store(true, Ordering::Relaxed);
                return Err(HumfolioError::new(
                    ErrorCode::MicDenied,
                    format!("unsupported microphone sample format: {other:?}"),
                ));
            }
        }
        .map_err(|e| {
            stop_flag.store(true, Ordering::Relaxed);
            HumfolioError::new(
                ErrorCode::MicDenied,
                format!("build_input_stream failed: {e}"),
            )
        })?;

        stream.play().map_err(|e| {
            stop_flag.store(true, Ordering::Relaxed);
            HumfolioError::new(ErrorCode::MicDenied, format!("mic stream.play failed: {e}"))
        })?;

        Ok(Self {
            _stream: Some(stream),
            drainer: Some(drainer),
            stop_flag,
            stream_lost,
            stream_error,
            live_rms_bits,
            max_rms_bits,
            captured_frames,
            downbeat,
            live_peaks,
            captured,
            device_name,
            native_sr,
            channels,
            started_at: Instant::now(),
            dropped_counter,
        })
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// Real-time microphone level RMS in `[0.0, 1.0]` for UI level meter (`01 R01`).
    pub fn live_level_rms(&self) -> f32 {
        f32::from_bits(self.live_rms_bits.load(Ordering::Relaxed))
    }

    /// Highest RMS level observed since recording began (used to detect muted/silent input).
    pub fn live_peak_rms(&self) -> f32 {
        f32::from_bits(self.max_rms_bits.load(Ordering::Relaxed))
    }

    /// Rolling recent `(min, max)` peak bins for live recording waveform feedback.
    pub fn live_waveform_peaks(&self) -> Vec<(f32, f32)> {
        self.live_peaks
            .lock()
            .map(|g| g.iter().copied().collect())
            .unwrap_or_default()
    }

    pub fn is_stream_lost(&self) -> bool {
        self.stream_lost.load(Ordering::Relaxed)
    }

    pub fn last_stream_error(&self) -> Option<String> {
        self.stream_error.lock().ok().and_then(|g| g.clone())
    }

    /// Mark playback start only once both devices are running. Samples already captured
    /// during output setup stay available to recover a pickup, outside the default trim.
    pub fn mark_count_in(&mut self, click_frames_48k: u64) {
        let start = self.captured_frames.load(Ordering::Relaxed);
        let duration = convert_frames(click_frames_48k, SAMPLE_RATE, self.native_sr);
        self.downbeat.store(start + duration, Ordering::Relaxed);
    }

    pub fn count_in_remaining_sec(&self) -> f64 {
        let frames = self.captured_frames.load(Ordering::Relaxed);
        self.downbeat.load(Ordering::Relaxed).saturating_sub(frames) as f64 / self.native_sr as f64
    }

    pub fn wall_elapsed_sec(&self) -> f64 {
        let offset = self.downbeat.load(Ordering::Relaxed) as f64 / self.native_sr as f64;
        (self.started_at.elapsed().as_secs_f64() - offset).max(0.)
    }

    pub fn captured_duration_sec(&self) -> f64 {
        let frames = self.captured_frames.load(Ordering::Relaxed);
        frames.saturating_sub(self.downbeat.load(Ordering::Relaxed)) as f64 / self.native_sr as f64
    }

    pub fn metrics(&self) -> AudioCallbackMetrics {
        self.dropped_counter.snapshot(0, self.native_sr)
    }

    /// Stop recording, drain tail buffers, immediately release OS input device, and normalize to `48 kHz` (`01 R01 / 02 §7.1`).
    pub fn stop_and_take(mut self) -> RecordedTake {
        // 1. Release input device immediately so mic indicator turns off
        self._stream.take();
        // 2. Signal drainer to flush remaining tail samples and exit
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(h) = self.drainer.take() {
            let _ = h.join();
        }
        let raw = self
            .captured
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default();
        let ch = usize::from(self.channels.max(1));
        let pcm_48k = if self.native_sr == SAMPLE_RATE || raw.is_empty() {
            raw
        } else {
            resample_linear_interleaved(&raw, ch, self.native_sr, SAMPLE_RATE)
        };
        let frame_count = (pcm_48k.len() / ch) as u64;
        let downbeat_frame = convert_frames(
            self.downbeat.load(Ordering::Relaxed),
            self.native_sr,
            SAMPLE_RATE,
        )
        .min(frame_count);
        let peak_rms = if downbeat_frame == 0 {
            self.live_peak_rms()
        } else {
            // A click leaking into the microphone cannot make an otherwise silent take valid.
            pcm_48k[downbeat_frame as usize * ch..]
                .chunks(480 * ch)
                .map(|samples| {
                    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
                })
                .fold(0., f32::max)
        };
        let dropped_samples = self.metrics().capture_dropped_frames * ch as u64;
        let stream_error = self.stream_error.lock().ok().and_then(|g| g.clone());
        RecordedTake {
            pcm_48k,
            channels: self.channels.max(1),
            native_sample_rate: self.native_sr,
            frame_count,
            downbeat_frame,
            peak_rms,
            device_name: self.device_name.clone(),
            dropped_samples,
            stream_interrupted: self.stream_lost.load(Ordering::Relaxed),
            stream_error,
        }
    }
}

impl Drop for AudioRecorder {
    fn drop(&mut self) {
        self._stream.take();
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(h) = self.drainer.take() {
            let _ = h.join();
        }
    }
}

fn resample_linear_interleaved(
    input: &[f32],
    channels: usize,
    src_sr: u64,
    dst_sr: u64,
) -> Vec<f32> {
    let in_frames = input.len() / channels;
    if in_frames == 0 {
        return Vec::new();
    }
    let out_frames = ((in_frames as f64) * (dst_sr as f64) / (src_sr as f64)).round() as usize;
    let mut out = Vec::with_capacity(out_frames * channels);
    let step = (src_sr as f64) / (dst_sr as f64);
    for f in 0..out_frames {
        let pos = f as f64 * step;
        let i0 = (pos.floor() as usize).min(in_frames - 1);
        let i1 = (i0 + 1).min(in_frames - 1);
        let frac = (pos - i0 as f64) as f32;
        for c in 0..channels {
            let s0 = input[i0 * channels + c];
            let s1 = input[i1 * channels + c];
            out.push(s0 * (1.0 - frac) + s1 * frac);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_includes_the_complete_musical_duration_after_the_count_in() {
        let native = 44_100;
        let offset = 441 + convert_frames(96_000, SAMPLE_RATE, native);
        let limit = capture_limit(offset, native, 2);
        assert_eq!(limit, 2 * (441 + 122 * 44_100));
        let complete_take = convert_frames((limit / 2) as u64, native, SAMPLE_RATE);
        assert_eq!(
            complete_take - convert_frames(offset, native, SAMPLE_RATE),
            120 * SAMPLE_RATE
        );
    }

    #[test]
    fn input_counts_one_device_callback_even_when_converting_multiple_chunks() {
        let (node, mut reader) = create_capture_ring(4096);
        let mut callback = InputCallback {
            node,
            channels: 2,
            scratch: vec![0.; 64],
        };
        callback.capture(&[1_i16; 256], f32::from);
        let metrics = reader.telemetry().snapshot(0, SAMPLE_RATE);
        assert_eq!(metrics.callbacks_executed, 1);
        assert!((metrics.block_budget_us - 666.667).abs() < 0.001);
        assert_eq!(reader.drain_into(&mut Vec::new()), 256);
    }
}
