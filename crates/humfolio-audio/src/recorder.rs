#![forbid(unsafe_code)]

//! Real CPAL microphone capture stream backed by lock-free SPSC ring buffer (`WP-07 / 01 R01 / 02 §7.1`).
//!
//! - Input permission is triggered ONLY when `AudioRecorder::start` is explicitly invoked by user action.
//! - Stop drains tail blocks and immediately drops the CPAL input stream.
//! - Stream interruption preserves all captured blocks and signals `stream_interrupted` for device rebuild (`DEVICE_LOST`).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use humfolio_core::{ErrorCode, HumfolioError, Result, SAMPLE_RATE};

use crate::{create_capture_ring, AudioDeviceInfo};

/// Completed microphone capture normalized to `48 kHz` (`I-02`).
#[derive(Clone, Debug)]
pub struct RecordedTake {
    pub pcm_48k: Vec<f32>,
    pub channels: u16,
    pub native_sample_rate: u64,
    pub frame_count: u64,
    pub dropped_samples: u64,
    pub stream_interrupted: bool,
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
    live_rms_bits: Arc<AtomicU32>,
    captured: Arc<Mutex<Vec<f32>>>,
    native_sr: u64,
    channels: u16,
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

        let supported = device.default_input_config().map_err(|e| {
            HumfolioError::new(
                ErrorCode::MicDenied,
                format!("microphone configuration rejected: {e}"),
            )
        })?;
        let native_sr = u64::from(supported.sample_rate().0);
        let channels = supported.channels();
        let sample_fmt = supported.sample_format();
        let config: StreamConfig = supported.into();

        // Pre-allocate ~500 ms capture ring buffer (`02 §5.2`)
        let cap_samples = ((native_sr as usize * usize::from(channels.max(1))) / 2).max(16_384);
        let (mut rt_cap, mut consumer) = create_capture_ring(cap_samples);
        let dropped_counter = Arc::clone(consumer.telemetry());

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stream_lost = Arc::new(AtomicBool::new(false));
        let live_rms_bits = Arc::new(AtomicU32::new(0));
        let captured = Arc::new(Mutex::new(Vec::<f32>::with_capacity(
            native_sr as usize * usize::from(channels.max(1)) * 10,
        )));

        let d_stop = Arc::clone(&stop_flag);
        let d_buf = Arc::clone(&captured);
        let d_rms = Arc::clone(&live_rms_bits);
        let max_samples = native_sr as usize * usize::from(channels.max(1)) * 120; // 120 s hard cap (`01 R01`)

        let drainer = thread::spawn(move || {
            let mut local = Vec::with_capacity(4096);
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
                    if let Ok(mut guard) = d_buf.lock() {
                        let rem = max_samples.saturating_sub(guard.len());
                        if rem > 0 {
                            guard.extend_from_slice(&local[..n.min(rem)]);
                        }
                    }
                } else if d_stop.load(Ordering::Relaxed) {
                    break;
                } else {
                    thread::sleep(Duration::from_millis(5));
                }
            }
        });

        let err_lost = Arc::clone(&stream_lost);
        let err_cb = move |_err: cpal::StreamError| {
            err_lost.store(true, Ordering::Relaxed);
        };

        let stream = match sample_fmt {
            SampleFormat::F32 => device.build_input_stream(
                &config,
                move |data: &[f32], _| {
                    let _ = rt_cap.push_captured_block(data);
                },
                err_cb,
                None,
            ),
            SampleFormat::I16 => {
                let mut scratch = vec![0.0f32; 8192];
                device.build_input_stream(
                    &config,
                    move |data: &[i16], _| {
                        let mut pos = 0;
                        while pos < data.len() {
                            let n = (data.len() - pos).min(scratch.len());
                            for i in 0..n {
                                scratch[i] = f32::from(data[pos + i]) / 32768.0;
                            }
                            let _ = rt_cap.push_captured_block(&scratch[..n]);
                            pos += n;
                        }
                    },
                    err_cb,
                    None,
                )
            }
            SampleFormat::U16 => {
                let mut scratch = vec![0.0f32; 8192];
                device.build_input_stream(
                    &config,
                    move |data: &[u16], _| {
                        let mut pos = 0;
                        while pos < data.len() {
                            let n = (data.len() - pos).min(scratch.len());
                            for i in 0..n {
                                scratch[i] = (f32::from(data[pos + i]) / 32767.5) - 1.0;
                            }
                            let _ = rt_cap.push_captured_block(&scratch[..n]);
                            pos += n;
                        }
                    },
                    err_cb,
                    None,
                )
            }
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
            live_rms_bits,
            captured,
            native_sr,
            channels,
            dropped_counter,
        })
    }

    /// Real-time microphone level RMS in `[0.0, 1.0]` for UI level meter (`01 R01`).
    pub fn live_level_rms(&self) -> f32 {
        f32::from_bits(self.live_rms_bits.load(Ordering::Relaxed))
    }

    pub fn is_stream_lost(&self) -> bool {
        self.stream_lost.load(Ordering::Relaxed)
    }

    pub fn captured_duration_sec(&self) -> f64 {
        let samples = self.captured.lock().map(|g| g.len()).unwrap_or(0);
        let frames = samples / usize::from(self.channels.max(1));
        frames as f64 / self.native_sr.max(1) as f64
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
        let dropped_samples = self
            .dropped_counter
            .snapshot(256, self.native_sr)
            .capture_dropped_frames;
        RecordedTake {
            pcm_48k,
            channels: self.channels.max(1),
            native_sample_rate: self.native_sr,
            frame_count,
            dropped_samples,
            stream_interrupted: self.stream_lost.load(Ordering::Relaxed),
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
