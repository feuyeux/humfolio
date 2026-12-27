#![forbid(unsafe_code)]

//! Real CPAL output playback stream backed by lock-free SPSC ring buffer (`WP-07 / 02 §5.2`).
//!
//! Architecture:
//! - Background feeder thread resamples 48 kHz stereo buffers to the output device's native rate/channels
//!   and fills the pre-allocated SPSC ring buffer.
//! - The CPAL real-time callback executes ONLY `RtPlaybackNode::process_block` (zero allocs, zero locks).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use humfolio_core::{ErrorCode, HumfolioError, Result, SAMPLE_RATE};

use crate::{create_playback_ring, AudioCallbackMetrics, RtTelemetry};

/// Active playback handle owning the CPAL stream and background feeder thread.
#[expect(
    missing_debug_implementations,
    reason = "owns a platform CPAL stream that intentionally does not implement Debug"
)]
pub struct AudioPlayer {
    _stream: Option<Stream>,
    feeder: Option<JoinHandle<()>>,
    stop_flag: Arc<AtomicBool>,
    playing: Arc<AtomicBool>,
    stream_lost: Arc<AtomicBool>,
    playhead_frame_48k: Arc<AtomicU64>,
    telemetry: Arc<RtTelemetry>,
    block_frames: usize,
    device_sr: u64,
}

impl AudioPlayer {
    /// Start playing an interleaved `48 kHz` stereo buffer on the system output device (`device_name = None` uses default).
    pub fn start_stereo_48k(
        stereo_48k: Arc<Vec<f32>>,
        start_frame: u64,
        loop_range: Option<(u64, u64)>,
        device_name: Option<&str>,
    ) -> Result<Self> {
        let host = cpal::default_host();
        let device = match device_name {
            Some(target) => host
                .output_devices()
                .map_err(|e| {
                    HumfolioError::new(ErrorCode::DeviceLost, format!("output_devices failed: {e}"))
                })?
                .find(|d| d.name().ok().as_deref() == Some(target))
                .ok_or_else(|| {
                    HumfolioError::new(
                        ErrorCode::DeviceLost,
                        format!("audio output device '{target}' not found"),
                    )
                })?,
            None => host.default_output_device().ok_or_else(|| {
                HumfolioError::new(
                    ErrorCode::DeviceLost,
                    "no default audio output device available",
                )
            })?,
        };

        let supported = device.default_output_config().map_err(|e| {
            HumfolioError::new(ErrorCode::DeviceLost, format!("output config error: {e}"))
        })?;
        let dev_sr = u64::from(supported.sample_rate().0);
        let dev_ch = usize::from(supported.channels()).max(1);
        let sample_fmt = supported.sample_format();
        let config: StreamConfig = supported.into();

        // Pre-allocate ~300 ms SPSC ring buffer outside the callback (`02 §5.2`)
        let cap_samples = ((dev_sr as usize * dev_ch) / 3).max(8192);
        let (mut prod, mut rt_node) = create_playback_ring(cap_samples);
        let telemetry = Arc::clone(prod.telemetry());

        let stop_flag = Arc::new(AtomicBool::new(false));
        let playing = Arc::new(AtomicBool::new(true));
        let stream_lost = Arc::new(AtomicBool::new(false));
        let playhead_frame_48k = Arc::new(AtomicU64::new(start_frame));

        let feeder_stop = Arc::clone(&stop_flag);
        let feeder_playing = Arc::clone(&playing);
        let feeder_head = Arc::clone(&playhead_frame_48k);
        let feeder_lost = Arc::clone(&stream_lost);

        // Pre-fill ring before starting stream so initial callback sees zero underruns
        let src_frames = stereo_48k.len() / 2;
        let ratio = SAMPLE_RATE as f64 / dev_sr as f64;
        let mut cursor_f = (start_frame as f64).min(src_frames as f64);

        let feeder = thread::spawn(move || {
            let chunk_frames = 512usize;
            let mut staging = vec![0.0f32; chunk_frames * dev_ch];
            while !feeder_stop.load(Ordering::Relaxed) && !feeder_lost.load(Ordering::Relaxed) {
                if !feeder_playing.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(8));
                    continue;
                }
                if prod.vacant_len() < staging.len() {
                    thread::sleep(Duration::from_millis(3));
                    continue;
                }
                let mut produced_frames = 0usize;
                for i in 0..chunk_frames {
                    let (lo_f, hi_f) = match loop_range {
                        Some((a, b)) if b > a => (a as f64, (b as f64).min(src_frames as f64)),
                        _ => (0.0, src_frames as f64),
                    };
                    if cursor_f >= hi_f {
                        if loop_range.is_some() && hi_f > lo_f {
                            cursor_f = lo_f;
                        } else {
                            // End of track reached
                            for s in &mut staging[i * dev_ch..] {
                                *s = 0.0;
                            }
                            if i > 0 {
                                let _ = prod.push_samples(&staging[..i * dev_ch]);
                            }
                            feeder_playing.store(false, Ordering::Relaxed);
                            return;
                        }
                    }
                    let idx0 = (cursor_f.floor() as usize).min(src_frames.saturating_sub(1));
                    let idx1 = (idx0 + 1).min(src_frames.saturating_sub(1));
                    let frac = (cursor_f - idx0 as f64) as f32;
                    let l = stereo_48k[idx0 * 2] * (1.0 - frac) + stereo_48k[idx1 * 2] * frac;
                    let r =
                        stereo_48k[idx0 * 2 + 1] * (1.0 - frac) + stereo_48k[idx1 * 2 + 1] * frac;
                    for c in 0..dev_ch {
                        staging[i * dev_ch + c] = if dev_ch == 1 {
                            0.5 * (l + r)
                        } else if c == 0 {
                            l
                        } else if c == 1 {
                            r
                        } else {
                            0.0
                        };
                    }
                    cursor_f += ratio;
                    produced_frames += 1;
                }
                if produced_frames > 0 {
                    let _ = prod.push_samples(&staging[..produced_frames * dev_ch]);
                    feeder_head.store(cursor_f.round() as u64, Ordering::Relaxed);
                }
            }
        });

        // Wait briefly for initial prefill (~10 ms)
        thread::sleep(Duration::from_millis(12));

        let err_lost = Arc::clone(&stream_lost);
        let err_cb = move |_err: cpal::StreamError| {
            err_lost.store(true, Ordering::Relaxed);
        };

        let stream = match sample_fmt {
            SampleFormat::F32 => device.build_output_stream(
                &config,
                move |data: &mut [f32], _| {
                    let _ = rt_node.process_block(data);
                },
                err_cb,
                None,
            ),
            SampleFormat::I16 => {
                // Pre-allocated scratch avoids callback heap allocation (`02 §5.2`)
                let mut scratch = vec![0.0f32; 8192];
                device.build_output_stream(
                    &config,
                    move |data: &mut [i16], _| {
                        let mut pos = 0;
                        while pos < data.len() {
                            let n = (data.len() - pos).min(scratch.len());
                            let _ = rt_node.process_block(&mut scratch[..n]);
                            for i in 0..n {
                                data[pos + i] =
                                    (scratch[i].clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
                            }
                            pos += n;
                        }
                    },
                    err_cb,
                    None,
                )
            }
            SampleFormat::U16 => {
                let mut scratch = vec![0.0f32; 8192];
                device.build_output_stream(
                    &config,
                    move |data: &mut [u16], _| {
                        let mut pos = 0;
                        while pos < data.len() {
                            let n = (data.len() - pos).min(scratch.len());
                            let _ = rt_node.process_block(&mut scratch[..n]);
                            for i in 0..n {
                                let norm = (scratch[i].clamp(-1.0, 1.0) * 0.5 + 0.5) * 65535.0;
                                data[pos + i] = norm as u16;
                            }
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
                    ErrorCode::DeviceLost,
                    format!("unsupported audio output sample format: {other:?}"),
                ));
            }
        }
        .map_err(|e| {
            stop_flag.store(true, Ordering::Relaxed);
            HumfolioError::new(
                ErrorCode::DeviceLost,
                format!("build_output_stream failed: {e}"),
            )
        })?;

        stream.play().map_err(|e| {
            stop_flag.store(true, Ordering::Relaxed);
            HumfolioError::new(ErrorCode::DeviceLost, format!("stream.play failed: {e}"))
        })?;

        Ok(Self {
            _stream: Some(stream),
            feeder: Some(feeder),
            stop_flag,
            playing,
            stream_lost,
            playhead_frame_48k,
            telemetry,
            block_frames: 256,
            device_sr: dev_sr,
        })
    }

    /// Build a sequential 48 kHz stereo A/B comparison buffer: vocal -> `gap_ms` (220 ms) silence -> piano (`02 §7.5`).
    pub fn build_ab_compare_buffer_48k(
        vocal_mono_or_stereo: &[f32],
        vocal_channels: u16,
        piano_stereo_48k: &[f32],
        gap_ms: u32,
    ) -> Vec<f32> {
        let vch = usize::from(vocal_channels.max(1));
        let v_frames = vocal_mono_or_stereo.len() / vch;
        let gap_frames = (SAMPLE_RATE as usize * gap_ms as usize) / 1000;
        let p_frames = piano_stereo_48k.len() / 2;
        let mut out = Vec::with_capacity((v_frames + gap_frames + p_frames) * 2);
        for f in 0..v_frames {
            let l = vocal_mono_or_stereo[f * vch];
            let r = if vch >= 2 {
                vocal_mono_or_stereo[f * vch + 1]
            } else {
                l
            };
            out.push(l);
            out.push(r);
        }
        out.resize(out.len() + gap_frames * 2, 0.0);
        out.extend_from_slice(piano_stereo_48k);
        out
    }

    pub fn current_frame_48k(&self) -> u64 {
        self.playhead_frame_48k.load(Ordering::Relaxed)
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed) && !self.stream_lost.load(Ordering::Relaxed)
    }

    pub fn is_stream_lost(&self) -> bool {
        self.stream_lost.load(Ordering::Relaxed)
    }

    pub fn metrics(&self) -> AudioCallbackMetrics {
        self.telemetry.snapshot(self.block_frames, self.device_sr)
    }

    pub fn stop(mut self) {
        self.shutdown_internal();
    }

    fn shutdown_internal(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        self.playing.store(false, Ordering::Relaxed);
        self._stream.take(); // Immediately releases audio stream & stops hanging notes
        if let Some(h) = self.feeder.take() {
            let _ = h.join();
        }
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.shutdown_internal();
    }
}
