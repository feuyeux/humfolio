#![forbid(unsafe_code)]

//! Real CPAL output playback stream backed by lock-free SPSC ring buffer (`WP-07 / 02 §5.2`).
//!
//! Architecture:
//! - Background feeder thread resamples 48 kHz stereo buffers to the output device's native rate/channels
//!   and fills the pre-allocated SPSC ring buffer.
//! - The CPAL callback converts samples and advances the playhead only as the ring drains.

use crate::{mix::FeederMix, PlaybackMix};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use humfolio_core::{ErrorCode, HumfolioError, Result, SAMPLE_RATE};

use crate::{create_playback_ring, AudioCallbackMetrics, RtPlaybackNode, RtTelemetry};

/// The feeder and callback share an immutable rate conversion and loop definition.
/// Underrun padding never advances the device frame index.
#[derive(Clone, Copy)]
struct Timeline {
    start: u64,
    end: u64,
    loop_start: Option<u64>,
    rate: u64,
}

impl Timeline {
    fn source_frame(self, device_frame: u64) -> f64 {
        let frame = self.start as f64 + device_frame as f64 * SAMPLE_RATE as f64 / self.rate as f64;
        if frame < self.end as f64 {
            frame
        } else if let Some(lo) = self.loop_start {
            lo as f64 + (frame - self.end as f64) % (self.end - lo) as f64
        } else {
            self.end as f64
        }
    }
}

struct OutputCallback {
    node: RtPlaybackNode,
    timeline: Timeline,
    channels: usize,
    scratch: Vec<f32>,
    consumed: u64,
    head: Arc<AtomicU64>,
    playing: Arc<AtomicBool>,
    drain_until: Option<Instant>,
    end: Arc<AtomicU64>,
}

impl OutputCallback {
    fn render<T: Copy>(&mut self, out: &mut [T], latency: Duration, convert: impl Fn(f32) -> T) {
        let now = Instant::now();
        let frames = out.len() / self.channels;
        if !self.playing.load(Ordering::Acquire) {
            // A prepared or cancelled stream never consumes staged audio.
            out.fill(convert(0.0));
            return;
        }
        if let Some(deadline) = self.drain_until {
            out.fill(convert(0.0));
            if now >= deadline {
                self.playing.store(false, Ordering::Release);
            }
        } else {
            let mut read = 0;
            for chunk in out.chunks_mut(self.scratch.len()) {
                let buf = &mut self.scratch[..chunk.len()];
                read += self.node.read_samples(buf);
                for (dst, sample) in chunk.iter_mut().zip(buf) {
                    *dst = convert(*sample);
                }
            }
            let delivered = read / self.channels;
            self.consumed += delivered as u64;
            self.timeline.end = self.end.load(Ordering::Acquire);
            let pos = self.timeline.source_frame(self.consumed);
            self.head.store(pos.round() as u64, Ordering::Relaxed);
            if pos >= self.timeline.end as f64 {
                // The last callback still has to reach the DAC. Keep the stream open
                // for its queued latency plus the non-silent portion of this block.
                let tail = Duration::from_secs_f64(delivered as f64 / self.timeline.rate as f64);
                self.drain_until = Some(now + latency + tail);
            } else if delivered < frames {
                self.node
                    .telemetry
                    .add_underrun((frames - delivered) as u64);
            }
        }
        self.node
            .telemetry
            .record_block(now.elapsed().as_nanos() as u64, frames);
    }
}

/// A bounded mailbox coalesces rapid slider changes. It is shared only
/// between the foreground and feeder threads, never the callback.
#[derive(Default, Debug)]
struct Updates {
    next: Option<PlaybackMix>,
    closed: bool,
}

/// The OS stream remains on its creating thread, including on platforms
/// where CPAL streams are !Send. Only the control handle crosses threads.
#[derive(Debug)]
pub struct AudioPlayer {
    owner: thread::Thread,
    stop_flag: Arc<AtomicBool>,
    playing: Arc<AtomicBool>,
    stream_lost: Arc<AtomicBool>,
    playhead_frame_48k: Arc<AtomicU64>,
    telemetry: Arc<RtTelemetry>,
    device_sr: u64,
    updates: Arc<Mutex<Updates>>,
}

impl AudioPlayer {
    /// Start playing an interleaved `48 kHz` stereo buffer on the system output device (`device_name = None` uses default).
    pub fn start_stereo_48k(
        stereo_48k: Arc<Vec<f32>>,
        start_frame: u64,
        loop_range: Option<(u64, u64)>,
        device_name: Option<&str>,
    ) -> Result<Self> {
        Self::start_mix_48k(
            PlaybackMix::stereo(stereo_48k),
            start_frame,
            loop_range,
            device_name,
        )
    }

    /// Switch sources or apply new stem gains without restarting the device clock.
    pub fn replace_mix(&self, mix: PlaybackMix) -> Result<()> {
        if self.is_stream_lost() {
            return Err(HumfolioError::new(
                ErrorCode::DeviceLost,
                "output device lost",
            ));
        }
        let mut updates = self
            .updates
            .lock()
            .map_err(|_| HumfolioError::new(ErrorCode::DeviceLost, "audio feeder unavailable"))?;
        if updates.closed || !self.is_playing() || mix.frames() == 0 {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "playback has ended or mix is empty",
            ));
        }
        updates.next = Some(mix);
        Ok(())
    }

    pub fn start_mix_48k(
        mix: PlaybackMix,
        start_frame: u64,
        loop_range: Option<(u64, u64)>,
        device_name: Option<&str>,
    ) -> Result<Self> {
        let player = Self::prepare_mix_48k(mix, start_frame, loop_range, device_name)?;
        player.activate()?;
        Ok(player)
    }

    /// Call on a worker. Opens the device and primes its ring without
    /// advancing the cursor. Dropping a stale job does not play a sample.
    pub fn prepare_mix_48k(
        mix: PlaybackMix,
        start_frame: u64,
        loop_range: Option<(u64, u64)>,
        device_name: Option<&str>,
    ) -> Result<Self> {
        let name = device_name.map(str::to_owned);
        let (publish, prepared) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("humfolio-output".into())
            .spawn(move || {
                match Self::open(mix, start_frame, loop_range, name.as_deref()) {
                    Ok((player, stream, feeder)) => {
                        let stop = Arc::clone(&player.stop_flag);
                        let lost = Arc::clone(&player.stream_lost);
                        if publish.send(Ok(player)).is_ok() {
                            while !stop.load(Ordering::Acquire) {
                                thread::park();
                            }
                        }
                        drop(stream);
                        feeder.thread().unpark();
                        if feeder.join().is_err() {
                            lost.store(true, Ordering::Release);
                        }
                    }
                    Err(error) => {
                        // The receiver may have gone away after an OS timeout.
                        drop(publish.send(Err(error)));
                    }
                }
            })
            .map_err(|e| {
                HumfolioError::new(ErrorCode::DeviceLost, format!("output thread failed: {e}"))
            })?;
        prepared.recv_timeout(Duration::from_secs(5)).map_err(|e| {
            HumfolioError::new(ErrorCode::DeviceLost, format!("opening output failed: {e}"))
        })?
    }

    /// Commit a prepared stream after checking the project and job revision.
    pub fn activate(&self) -> Result<()> {
        if self.is_stream_lost() || self.stop_flag.load(Ordering::Acquire) {
            return Err(HumfolioError::new(
                ErrorCode::DeviceLost,
                "output device lost",
            ));
        }
        self.playing.store(true, Ordering::Release);
        Ok(())
    }

    fn open(
        mix: PlaybackMix,
        start_frame: u64,
        loop_range: Option<(u64, u64)>,
        device_name: Option<&str>,
    ) -> Result<(Self, Stream, JoinHandle<()>)> {
        if mix.frames() == 0 {
            return Err(HumfolioError::new(
                ErrorCode::ClipRange,
                "empty playback buffer",
            ));
        }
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
        let dev_ch = usize::from(supported.channels());
        if dev_sr == 0 || dev_ch == 0 {
            return Err(HumfolioError::new(
                ErrorCode::DeviceLost,
                "invalid output device format",
            ));
        }
        let sample_fmt = supported.sample_format();
        let config: StreamConfig = supported.into();

        // Bound control latency while leaving room for larger device callbacks.
        let cap_samples = (dev_sr as usize / 25).max(2048) * dev_ch;
        let (mut prod, rt_node) = create_playback_ring(cap_samples);
        let telemetry = Arc::clone(prod.telemetry());

        let stop_flag = Arc::new(AtomicBool::new(false));
        let playing = Arc::new(AtomicBool::new(false));
        let stream_lost = Arc::new(AtomicBool::new(false));
        let src_frames = mix.frames();
        let end = src_frames as u64;
        let loop_range = loop_range
            .map(|(lo, hi)| (lo, hi.min(end)))
            .filter(|(lo, hi)| hi > lo);
        let mut timeline = Timeline {
            start: start_frame.min(end),
            end: loop_range.map_or(end, |(_, hi)| hi),
            loop_start: loop_range.map(|(lo, _)| lo),
            rate: dev_sr,
        };
        let playhead_frame_48k = Arc::new(AtomicU64::new(timeline.source_frame(0).round() as u64));
        let end = Arc::new(AtomicU64::new(timeline.end));
        let mut callback = OutputCallback {
            end: Arc::clone(&end),
            node: rt_node,
            timeline,
            channels: dev_ch,
            scratch: vec![0.0; 1024 * dev_ch],
            consumed: 0,
            head: Arc::clone(&playhead_frame_48k),
            playing: Arc::clone(&playing),
            drain_until: None,
        };
        let feeder_stop = Arc::clone(&stop_flag);
        let feeder_lost = Arc::clone(&stream_lost);
        let updates = Arc::new(Mutex::new(Updates::default()));
        let inbox = Arc::clone(&updates);
        let (ready, prefilled) = mpsc::sync_channel(1);
        let feeder = thread::Builder::new()
            .name("humfolio-playback".into())
            .spawn(move || {
                let mut changed = FeederMix::new(mix, dev_sr);
                let mut produced = 0;
                let mut ready = Some(ready);
                let chunk_frames = 256usize;
                let mut staging = vec![0.0f32; chunk_frames * dev_ch];
                while !feeder_stop.load(Ordering::Relaxed) && !feeder_lost.load(Ordering::Relaxed) {
                    if prod.vacant_len() < staging.len() {
                        thread::park_timeout(Duration::from_millis(1));
                        continue;
                    }
                    if changed.ready() {
                        let Ok(mut pending) = inbox.lock() else {
                            feeder_lost.store(true, Ordering::Relaxed);
                            return;
                        };
                        if let Some(next) = pending.next.take() {
                            if timeline.loop_start.is_none() {
                                timeline.end = next.frames() as u64;
                                end.store(timeline.end, Ordering::Release);
                            }
                            changed.switch(next);
                        }
                    }
                    let mut n = 0;
                    for frame in staging.chunks_exact_mut(dev_ch) {
                        let cursor = timeline.source_frame(produced);
                        if cursor >= timeline.end as f64 {
                            break;
                        }
                        let [l, r] = changed.sample(cursor);
                        if dev_ch == 1 {
                            frame[0] = 0.5 * (l + r);
                        } else {
                            frame[0] = l;
                            frame[1] = r;
                        }
                        produced += 1;
                        n += dev_ch;
                    }
                    let finished = timeline.source_frame(produced) >= timeline.end as f64;
                    if finished {
                        if let Ok(mut pending) = inbox.lock() {
                            pending.closed = true;
                        }
                    }
                    if prod.push_samples(&staging[..n]) != n {
                        feeder_lost.store(true, Ordering::Release);
                        return;
                    }
                    // Prime at least a typical device block (or the whole short clip).
                    if finished || produced >= 1024 {
                        if let Some(tx) = ready.take() {
                            if tx.send(()).is_err() {
                                return;
                            }
                        }
                    }
                    if finished {
                        return;
                    }
                }
            })
            .map_err(|e| {
                HumfolioError::new(
                    ErrorCode::DeviceLost,
                    format!("playback feeder failed: {e}"),
                )
            })?;
        prefilled
            .recv_timeout(Duration::from_secs(1))
            .map_err(|e| {
                stop_flag.store(true, Ordering::Release);
                HumfolioError::new(
                    ErrorCode::DeviceLost,
                    format!("playback prefill failed: {e}"),
                )
            })?;

        let err_lost = Arc::clone(&stream_lost);
        let err_cb = move |_err: cpal::StreamError| {
            err_lost.store(true, Ordering::Relaxed);
        };

        let latency = |info: &cpal::OutputCallbackInfo| {
            let stamp = info.timestamp();
            stamp
                .playback
                .duration_since(&stamp.callback)
                .unwrap_or_default()
        };
        let stream = match sample_fmt {
            SampleFormat::F32 => device.build_output_stream(
                &config,
                move |data: &mut [f32], info| callback.render(data, latency(info), |s| s),
                err_cb,
                None,
            ),
            SampleFormat::I16 => device.build_output_stream(
                &config,
                move |data: &mut [i16], info| {
                    callback.render(data, latency(info), |s| {
                        (s.clamp(-1., 1.) * f32::from(i16::MAX)) as i16
                    })
                },
                err_cb,
                None,
            ),
            SampleFormat::U16 => device.build_output_stream(
                &config,
                move |data: &mut [u16], info| {
                    callback.render(data, latency(info), |s| {
                        ((s.clamp(-1., 1.) * 0.5 + 0.5) * 65535.) as u16
                    })
                },
                err_cb,
                None,
            ),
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

        Ok((
            Self {
                owner: thread::current(),
                stop_flag,
                playing,
                stream_lost,
                playhead_frame_48k,
                telemetry,
                device_sr: dev_sr,
                updates,
            },
            stream,
            feeder,
        ))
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
        self.playing.load(Ordering::Acquire) && !self.stream_lost.load(Ordering::Relaxed)
    }

    pub fn is_stream_lost(&self) -> bool {
        self.stream_lost.load(Ordering::Relaxed)
    }

    pub fn metrics(&self) -> AudioCallbackMetrics {
        self.telemetry.snapshot(0, self.device_sr)
    }

    pub fn stop(self) {
        drop(self);
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        // Do not wait for platform teardown or deallocation of large stems
        // on the UI thread. The callback starts outputting silence at once.
        self.playing.store(false, Ordering::Release);
        self.stop_flag.store(true, Ordering::Release);
        self.owner.unpark();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_plays_the_final_transient_before_signalling_completion() {
        let (mut producer, node) = create_playback_ring(32_000);
        let mut callback = OutputCallback {
            node,
            end: Arc::new(AtomicU64::new(12_000)),
            timeline: Timeline {
                start: 0,
                end: 12_000,
                loop_start: None,
                rate: SAMPLE_RATE,
            },
            channels: 2,
            scratch: vec![0.; 256],
            consumed: 0,
            head: Arc::new(AtomicU64::new(0)),
            playing: Arc::new(AtomicBool::new(true)),
            drain_until: None,
        };
        let mut audio = vec![0.; 24_000];
        audio[23_999] = 0.75;
        assert_eq!(producer.push_samples(&audio), audio.len());
        drop(producer);
        assert_eq!(callback.head.load(Ordering::Relaxed), 0);
        let mut output = [1.; 512];
        callback.playing.store(false, Ordering::Release);
        callback.render(&mut output, Duration::ZERO, |s| s);
        assert_eq!(output, [0.; 512]);
        assert_eq!(callback.consumed, 0);
        callback.playing.store(true, Ordering::Release);
        for n in 1..=46 {
            callback.render(&mut output, Duration::ZERO, |s| s);
            assert_eq!(callback.head.load(Ordering::Relaxed), n * 256);
            assert!(callback.playing.load(Ordering::Acquire));
            assert!(callback.drain_until.is_none());
        }
        callback.render(&mut output, Duration::from_secs(1), |s| s);
        assert_eq!(output[447], 0.75);
        assert_eq!(output[448], 0.);
        assert_eq!(callback.head.load(Ordering::Relaxed), 12_000);
        assert!(callback.playing.load(Ordering::Acquire));
        let metrics = callback.node.telemetry.snapshot(0, SAMPLE_RATE);
        assert_eq!(metrics.callbacks_executed, 47);
        assert_eq!(metrics.playback_underruns, 0);
        callback.drain_until = Some(Instant::now());
        callback.render(&mut output, Duration::ZERO, |s| s);
        assert!(!callback.playing.load(Ordering::Acquire));
    }

    #[test]
    fn cursor_respects_source_offset_native_rate_and_loop_bounds() {
        let timeline = Timeline {
            start: 12_000,
            end: 60_000,
            loop_start: Some(36_000),
            rate: 44_100,
        };
        assert_eq!(timeline.source_frame(22_050), 36_000.);
        assert_eq!(timeline.source_frame(44_100), 36_000.);
        assert_eq!(timeline.source_frame(55_125), 48_000.);
    }
}
