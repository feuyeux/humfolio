//! Bounded project-local LRU. Only synthesized, pre-gain stems enter the
//! cache. Bus validation always runs, even when every stem is already hot.
use super::*;
use humfolio_audio::PlaybackMix;
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex, Weak,
};

const CACHE_BYTES: usize = 448 * 1024 * 1024;
const MAX_RENDER_BYTES: usize = 768 * 1024 * 1024;

#[derive(Debug)]
struct Stem {
    track: ArrangementTrack,
    frames: usize,
    lead: Option<LeadTimbre>,
    clock: Clock,
    sf2: Option<Weak<SoundFont>>,
    pcm: Arc<Vec<f32>>,
}

#[derive(Debug, PartialEq, Clone)]
enum Clock {
    Steady(u16),
    Follow(Vec<humfolio_core::BeatAnchor>),
}

#[derive(Default, Debug)]
struct Cache {
    recent: VecDeque<Stem>,
    bytes: usize,
    hits: u64,
    generation: u64,
}

#[derive(Debug, Default, Clone)]
pub struct StemCache {
    state: Arc<Mutex<Cache>>,
    cancelled: Option<Arc<AtomicBool>>,
}

impl StemCache {
    pub fn with_cancel_token(&self, token: Arc<AtomicBool>) -> Self {
        Self {
            state: Arc::clone(&self.state),
            cancelled: Some(token),
        }
    }

    fn check_cancelled(&self) -> Result<()> {
        if self
            .cancelled
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Acquire))
        {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "render cancelled",
            ));
        }
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn clear(&self) {
        let mut cache = self.lock();
        cache.generation = cache.generation.wrapping_add(1);
        cache.hits = 0;
        cache.recent.clear();
        cache.bytes = 0;
    }

    pub fn hit_count(&self) -> u64 {
        self.lock().hits
    }

    /// Resolve gains at mix time; neither gain nor mute can invalidate the
    /// timbre, the rendered events, the SoundFont, or the exact time base.
    #[expect(
        clippy::too_many_arguments,
        reason = "cache identity includes clock, patch, frame count and deletion generation"
    )]
    fn stem(
        &self,
        track: &ArrangementTrack,
        lead: Option<LeadTimbre>,
        frames: usize,
        clock: &Clock,
        sf2: Option<&Sf2Bank>,
        tick_to_frame: &impl Fn(u64) -> Result<usize>,
        generation: u64,
    ) -> Result<(Arc<Vec<f32>>, f32)> {
        self.check_cancelled()?;
        let gain = 10.0f32.powf(track.gain_db / 20.0);
        if !gain.is_finite() {
            return Err(HumfolioError::new(
                ErrorCode::ExportFailed,
                "invalid track gain",
            ));
        }
        let bank = sf2.map(|b| Arc::downgrade(&b.sf));
        {
            let mut cache = self.lock();
            let pos = cache.recent.iter().position(|s| {
                let same_bank = match (&s.sf2, &bank) {
                    (None, None) => true,
                    (Some(a), Some(b)) => a.ptr_eq(b),
                    _ => false,
                };
                same_bank
                    && s.frames == frames
                    && s.track.role == track.role
                    && s.lead == lead
                    && s.track.timbre == track.timbre
                    && s.track.events == track.events
                    && &s.clock == clock
            });
            if let Some(hit) = pos.and_then(|i| cache.recent.remove(i)) {
                let pcm = Arc::clone(&hit.pcm);
                cache.recent.push_front(hit);
                cache.hits += 1;
                return Ok((pcm, gain));
            }
        }
        let mut pcm = vec![0.; frames * 2];
        let mut dry = track.clone();
        dry.gain_db = 0.;
        let check = |tick| {
            self.check_cancelled()?;
            tick_to_frame(tick)
        };
        if let Some(b) = sf2 {
            render_track_rustysynth(&dry, b, &check, &mut pcm, lead, || self.check_cancelled())?;
        } else {
            render_track_builtin(&dry, &check, &mut pcm, lead)?;
        }
        if pcm.iter().any(|s| !s.is_finite()) {
            return Err(HumfolioError::new(
                ErrorCode::ExportFailed,
                "non-finite synthesized stem",
            ));
        }
        let pcm = Arc::new(pcm);
        let bytes = pcm.len() * size_of::<f32>();
        let mut cache = self.lock();
        self.check_cancelled()?;
        if cache.generation == generation && bytes <= CACHE_BYTES {
            while cache.bytes + bytes > CACHE_BYTES || cache.recent.len() >= 64 {
                let Some(old) = cache.recent.pop_back() else {
                    break;
                };
                cache.bytes -= old.pcm.len() * size_of::<f32>();
            }
            cache.bytes += bytes;
            cache.recent.push_front(Stem {
                track: dry,
                frames,
                lead,
                clock: clock.clone(),
                sf2: bank,
                pcm: Arc::clone(&pcm),
            });
        }
        Ok((pcm, gain))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the cache mirrors the public render contract"
    )]
    pub fn render_mix(
        &self,
        melody: &Melody,
        arrangement: &Arrangement,
        mode: PlaybackMode,
        bus: MixBusMode,
        beat_map: Option<&BeatMap>,
        vocal_pcm_48k: Option<&[f32]>,
        vocal_channels: u16,
        sf2: Option<&Sf2Bank>,
        steady_bpm_override: Option<u16>,
        lead_timbre: LeadTimbre,
    ) -> Result<PlaybackMix> {
        self.check_cancelled()?;
        let generation = self.lock().generation;
        if arrangement.melody_id != melody.melody_id() {
            return Err(HumfolioError::new(
                ErrorCode::MelodyChanged,
                "arrangement melodyId mismatch",
            ));
        }

        // Hard I-05 guard: PureBacking MUST NEVER accept MelodyGuide tracks or raw vocal audio!
        if bus == MixBusMode::PureBacking {
            if vocal_pcm_48k.is_some() {
                return Err(HumfolioError::new(
                    ErrorCode::ExportFailed,
                    "I-05 violation: raw vocal audio injected into PureBacking export bus",
                ));
            }
            if arrangement
                .tracks
                .iter()
                .any(|t| !t.muted && t.role == TrackRole::MelodyGuide && !t.events.is_empty())
            {
                return Err(HumfolioError::new(
                    ErrorCode::ExportFailed,
                    "I-05 violation: MelodyGuide track injected into PureBacking export bus",
                ));
            }
        }

        // Hard I-05 guard: all backing tracks muted -> AUDIO_ALL_MUTED
        if matches!(bus, MixBusMode::PureBacking | MixBusMode::VocalMix)
            && !arrangement.has_active_backing_track()
        {
            return Err(HumfolioError::new(
                ErrorCode::AudioAllMuted,
                "all backing tracks are muted; enable at least one backing track before export",
            ));
        }

        if bus == MixBusMode::VocalMix && mode != PlaybackMode::FollowVocal {
            return Err(HumfolioError::new(
                ErrorCode::InvalidBeatMap,
                "VocalMix requires FollowVocal playback mode",
            ));
        }
        // Choose one clock for the whole render. Switching to absolute steady time
        // at a missing anchor can place note-off before note-on.
        if mode == PlaybackMode::FollowVocal
            && !beat_map.is_some_and(|map| covers_follow_vocal(map, melody, Some(arrangement)))
        {
            return Err(HumfolioError::new(
            ErrorCode::InvalidBeatMap,
            "FollowVocal needs a reliable map covering every note. Realign or use steady tempo.",
        ));
        }

        let bpm = steady_bpm_override.unwrap_or(melody.bpm());
        let tick_to_frame = |tick: u64| -> Result<usize> {
            let frame = match mode {
                PlaybackMode::FollowVocal => beat_map.and_then(|map| map.frame_at(tick)),
                PlaybackMode::SteadyTempo => steady_tick_to_frame(tick, bpm),
            };
            frame.and_then(|f| usize::try_from(f).ok()).ok_or_else(|| {
                HumfolioError::new(
                    ErrorCode::InvalidBeatMap,
                    "event outside the playback clock",
                )
            })
        };

        // Determine total render length with 1.0 s natural release tail (`02 §7.5`)
        let tail_frames = SAMPLE_RATE as usize;
        let mut max_end_frame = tick_to_frame(melody.end_tick())?;
        for tr in &arrangement.tracks {
            if tr.muted {
                continue;
            }
            for ev in &tr.events {
                let end_f =
                    tick_to_frame(ev.onset_tick.checked_add(ev.duration_tick).ok_or_else(
                        || HumfolioError::new(ErrorCode::InvalidBeatMap, "event tick overflow"),
                    )?)?;
                max_end_frame = max_end_frame.max(end_f);
            }
        }
        let total_frames = max_end_frame
            .checked_add(tail_frames)
            .ok_or_else(|| HumfolioError::new(ErrorCode::ClipRange, "render length overflow"))?;
        let clock = match mode {
            PlaybackMode::SteadyTempo => Clock::Steady(bpm),
            PlaybackMode::FollowVocal => {
                Clock::Follow(beat_map.map(|m| m.anchors().to_vec()).unwrap_or_default())
            }
        };
        let active = arrangement
            .tracks
            .iter()
            .filter(|t| !t.muted && t.role.is_backing() && !t.events.is_empty());
        let count = active.clone().count() + usize::from(bus == MixBusMode::GuideAudition);
        if total_frames > MAX_RENDER_BYTES / 8 / count.max(1) {
            return Err(HumfolioError::new(
                ErrorCode::ClipRange,
                "mix exceeds render memory budget",
            ));
        }

        let mut stems = Vec::with_capacity(count + 1);
        for tr in active {
            stems.push(self.stem(
                tr,
                None,
                total_frames,
                &clock,
                sf2,
                &tick_to_frame,
                generation,
            )?);
        }
        // Add guide melody instrument in GuideAudition mode
        if bus == MixBusMode::GuideAudition {
            let guide_track = ArrangementTrack {
                track_id: "guide".into(),
                name: "Melody Guide".into(),
                role: TrackRole::MelodyGuide,
                timbre: None,
                gain_db: 2.5,
                muted: false,
                events: melody
                    .notes()
                    .iter()
                    .map(|n| humfolio_core::TrackEvent {
                        bar_index: 1,
                        pitch: n.pitch,
                        onset_tick: n.onset_tick,
                        duration_tick: n.duration_tick,
                        velocity: 108,
                    })
                    .collect(),
            };
            stems.push(self.stem(
                &guide_track,
                Some(lead_timbre),
                total_frames,
                &clock,
                sf2,
                &tick_to_frame,
                generation,
            )?);
        }
        if bus == MixBusMode::VocalMix {
            let channels = usize::from(vocal_channels);
            let vocal = vocal_pcm_48k
                .filter(|v| {
                    (1..=2).contains(&channels)
                        && !v.is_empty()
                        && v.len().is_multiple_of(channels)
                        && v.len() / channels <= 120 * SAMPLE_RATE as usize
                        && v.iter().all(|s| s.is_finite())
                })
                .ok_or_else(|| {
                    HumfolioError::new(
                        ErrorCode::ExportFailed,
                        "VocalMix requires valid mono/stereo vocal data",
                    )
                })?;
            let mut stereo = Vec::with_capacity((vocal.len() / channels + tail_frames) * 2);
            for frame in vocal.chunks_exact(channels) {
                stereo.extend([frame[0], frame[channels - 1]]);
            }
            stereo.resize(stereo.len() + 2 * tail_frames, 0.);
            stems.push((Arc::new(stereo), 1.));
        }
        self.check_cancelled()?;
        Ok(PlaybackMix::from_stems(stems))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the cache mirrors the public render contract"
    )]
    pub fn render_offline(
        &self,
        melody: &Melody,
        arrangement: &Arrangement,
        mode: PlaybackMode,
        bus: MixBusMode,
        beat_map: Option<&BeatMap>,
        vocal_pcm_48k: Option<&[f32]>,
        vocal_channels: u16,
        sf2: Option<&Sf2Bank>,
        steady_bpm_override: Option<u16>,
        lead_timbre: LeadTimbre,
    ) -> Result<RenderedAudio> {
        let mix = self.render_mix(
            melody,
            arrangement,
            mode,
            bus,
            beat_map,
            vocal_pcm_48k,
            vocal_channels,
            sf2,
            steady_bpm_override,
            lead_timbre,
        )?;
        let stereo = mix.render_interleaved();
        let total_frames = mix.frames();
        self.check_cancelled()?;
        // Loudness matching, soft limiter (zero clipping > 0.98), non-finite & silence checks (`02 §7.5`)
        let mut peak = 0.0f32;
        let mut sum_sq = 0.0f64;
        for s in &stereo {
            if !s.is_finite() {
                return Err(HumfolioError::new(
                    ErrorCode::ExportFailed,
                    "synthesizer produced non-finite sample",
                ));
            }
            peak = peak.max(s.abs());
            sum_sq += f64::from(*s) * f64::from(*s);
        }

        if peak < 1e-5 {
            return Err(HumfolioError::new(
                ErrorCode::ExportFailed,
                "rendered audio is completely silent",
            ));
        }

        let rms = (sum_sq / stereo.len() as f64).sqrt() as f32;
        let rms_db = 20.0 * rms.max(1e-9).log10();

        Ok(RenderedAudio {
            sample_rate: SAMPLE_RATE,
            channels: 2,
            frame_count: total_frames as u64,
            stereo_interleaved: stereo,
            peak_abs: peak,
            rms_db,
        })
    }
}
