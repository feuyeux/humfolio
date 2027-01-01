#![forbid(unsafe_code)]
//! Cached playback preparation and exact project-clock cursor interpolation.

use std::sync::Arc;

use crate::workflow::mono_or_stereo_to_stereo;
use crate::{AppController, StepPage};
use humfolio_audio::{AudioPlayer, AuditionSource, PlaybackMix};
use humfolio_core::{
    Arrangement, BeatMap, Draft, ErrorCode, HumfolioError, LeadTimbre, Melody, PlaybackMode,
    Result, SAMPLE_RATE, TICKS_PER_QUARTER,
};
use humfolio_media::DecodedAudio;
use humfolio_synth::{render_melody_only_offline, MixBusMode};

#[derive(Default)]
pub(crate) enum PlaybackPosition {
    #[default]
    NoScore,
    Steady(u16),
    Follow(BeatMap),
}
impl PlaybackPosition {
    pub fn tick(&self, frame: u64) -> Option<u64> {
        match self {
            Self::NoScore => None,
            Self::Steady(bpm) => {
                let rate = SAMPLE_RATE * 60;
                Some((frame * u64::from(*bpm) * TICKS_PER_QUARTER + rate / 2) / rate)
            }
            Self::Follow(map) => map.tick_at_frame(frame),
        }
    }
}

fn preview(decoded: &DecodedAudio, start: f64, end: f64) -> Result<(Vec<f32>, f64)> {
    let ch = usize::from(decoded.channels.max(1));
    let frames = decoded.interleaved.len() / ch;
    let to_frame = |sec: f64| ((sec.max(0.) * SAMPLE_RATE as f64).round() as usize).min(frames);
    let (a, b) = (to_frame(start), to_frame(end));
    if a >= b {
        return Err(HumfolioError::new(ErrorCode::ClipRange, "empty selection"));
    }
    Ok((
        mono_or_stereo_to_stereo(&decoded.interleaved[a * ch..b * ch], decoded.channels),
        a as f64 / SAMPLE_RATE as f64,
    ))
}

enum PreparedPlayback {
    Switch(PlaybackMix),
    Start(AudioPlayer),
}

fn prepare(samples: Vec<f32>) -> Result<AudioPlayer> {
    AudioPlayer::prepare_mix_48k(PlaybackMix::stereo(Arc::new(samples)), 0, None, None)
}

impl AppController {
    pub fn playback_device_lost(&self) -> bool {
        self.player
            .as_ref()
            .is_some_and(AudioPlayer::is_stream_lost)
    }

    pub fn selection_preview_stereo_48k(&self) -> Result<(Vec<f32>, f64)> {
        let audio = self
            .active_decoded
            .as_ref()
            .ok_or_else(|| HumfolioError::new(ErrorCode::ClipRange, "no input"))?;
        preview(audio, self.trim_start_sec, self.trim_end_sec)
    }

    pub fn play_selection_preview(&mut self) -> Result<()> {
        let audio = self
            .active_decoded
            .clone()
            .ok_or_else(|| HumfolioError::new(ErrorCode::ClipRange, "no input"))?;
        let (start, end) = (self.trim_start_sec, self.trim_end_sec);
        self.schedule_preview(move |control| {
            let (samples, origin) = preview(&audio, start, end)?;
            let player = prepare(samples)?;
            control.checkpoint(95)?;
            Ok(Box::new(move |app| {
                app.stop_audio();
                app.install_mix(
                    AuditionSource::VocalRaw,
                    PreparedPlayback::Start(player),
                    PlaybackPosition::NoScore,
                )?;
                app.playback_origin_sec = origin;
                Ok(String::new())
            }))
        })
    }

    pub fn play_melody_only(&mut self) -> Result<()> {
        self.begin_mix(AuditionSource::PianoGuide, None)
    }

    pub fn play_audible_preview(&mut self, source: AuditionSource) -> Result<()> {
        if source == AuditionSource::VocalRaw
            && (self.step == StepPage::Record || self.active_prepared_clip.is_none())
        {
            return self.play_selection_preview();
        }
        let snap = self.current_snapshot()?;
        let arr = snap
            .arrangements
            .into_iter()
            .find(|a| Some(&a.arrangement_id) == snap.project.active_arrangement_id.as_ref());
        self.begin_mix(source, arr)
    }

    pub(crate) fn refresh_playback(&mut self) -> Result<()> {
        if self.session.playing
            && self.is_playing_audio()
            && self.audition_source != AuditionSource::VocalRaw
        {
            if self.step == StepPage::Edit {
                self.play_melody_only()?;
            } else {
                self.play_audible_preview(self.audition_source)?;
            }
        }
        Ok(())
    }

    fn begin_mix(&mut self, source: AuditionSource, arr: Option<Arrangement>) -> Result<()> {
        let snap = self.current_snapshot()?;
        let mel = if let Some(mid) = snap.project.active_melody_id.as_deref() {
            snap.melodies.iter().find(|m| m.melody_id() == mid).cloned()
        } else {
            snap.drafts
                .iter()
                .find(|d| Some(&d.draft_id) == snap.project.active_draft_id.as_ref())
                .and_then(|draft| Melody::lock_from_draft(draft, "preview".into(), 0, 0).ok())
        }
        .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "missing melody"))?;
        let mode = self.playback_mode;
        let map = snap
            .active_beat_map()
            .filter(|_| mode == PlaybackMode::FollowVocal)
            .cloned();
        let arr = arr.unwrap_or_else(|| Arrangement {
            arrangement_id: "lead".into(),
            project_id: snap.project.project_id,
            melody_id: mel.melody_id().to_owned(),
            parent_arrangement_id: None,
            style: self.active_style,
            seed: 1,
            density: Default::default(),
            harmony_flavor: Default::default(),
            lead_timbre: self.lead_timbre,
            template_version: String::new(),
            chords: vec![],
            fixed_bars: vec![],
            tracks: vec![],
            favorited: false,
            created_at: 0,
        });
        let clip = self.active_prepared_clip.clone();
        let bank = self.active_sf2.clone();
        let lead = self.lead_timbre;
        let stems = self.stems.clone();
        let switching = self.is_playing_audio() && self.session.playing;
        self.schedule_preview(move |control| {
            control.checkpoint(20)?;
            let mix = if source == AuditionSource::VocalRaw {
                let prep =
                    clip.ok_or_else(|| HumfolioError::new(ErrorCode::ClipRange, "no vocal clip"))?;
                PlaybackMix::stereo(Arc::new(mono_or_stereo_to_stereo(
                    &prep.clip_pcm_48k,
                    prep.source_clip.channels,
                )))
            } else {
                let bus = match source {
                    AuditionSource::BackingOnly => MixBusMode::PureBacking,
                    AuditionSource::VocalWithBacking => MixBusMode::VocalMix,
                    _ => MixBusMode::GuideAudition,
                };
                let vocal = clip.filter(|_| bus == MixBusMode::VocalMix);
                stems
                    .with_cancel_token(Arc::clone(&control.cancel))
                    .render_mix(
                        &mel,
                        &arr,
                        mode,
                        bus,
                        map.as_ref(),
                        vocal.as_ref().map(|v| v.clip_pcm_48k.as_slice()),
                        vocal.as_ref().map_or(1, |v| v.source_clip.channels),
                        bank.as_deref(),
                        None,
                        lead,
                    )?
            };
            control.checkpoint(95)?;
            let mix = if switching {
                PreparedPlayback::Switch(mix)
            } else {
                PreparedPlayback::Start(AudioPlayer::prepare_mix_48k(mix, 0, None, None)?)
            };
            let position = map.map_or(
                PlaybackPosition::Steady(mel.bpm()),
                PlaybackPosition::Follow,
            );
            Ok(Box::new(move |app| {
                if !switching || app.is_playing_audio() {
                    app.install_mix(source, mix, position)?;
                }
                Ok(String::new())
            }))
        })
    }

    fn install_mix(
        &mut self,
        source: AuditionSource,
        mix: PreparedPlayback,
        position: PlaybackPosition,
    ) -> Result<()> {
        match mix {
            PreparedPlayback::Switch(mix) => {
                let Some(player) = self
                    .player
                    .as_ref()
                    .filter(|p| self.session.playing && p.is_playing())
                else {
                    return Ok(());
                };
                if let Err(err) = player.replace_mix(mix) {
                    self.stop_audio();
                    return Err(err);
                }
                self.clock.switch_source(source);
            }
            PreparedPlayback::Start(player) => {
                self.stop_audio();
                player.activate()?;
                self.player = Some(player);
                self.play_normal(source);
            }
        }
        self.audition_source = source;
        self.playback_position = position;
        Ok(())
    }
    /// Toggle play/stop for the `Space` shortcut based on the current workflow step.
    pub fn toggle_play_pause(&mut self) -> Result<()> {
        if self.is_playing_audio() {
            self.stop_audio();
            return Ok(());
        }
        if self.is_recording() || self.has_active_job() {
            return Ok(());
        }
        match self.step {
            StepPage::Record => self.play_selection_preview(),
            StepPage::Edit => self.play_melody_only(),
            StepPage::Arrange
                if self
                    .current_snapshot()?
                    .project
                    .active_arrangement_id
                    .is_none() =>
            {
                self.play_melody_only()
            }
            StepPage::Arrange | StepPage::Export => {
                self.play_audible_preview(AuditionSource::PianoGuide)
            }
        }
    }

    /// Compare the selected note or contiguous range with its original vocal segment.
    pub fn play_ab_compare_for_selected(&mut self) -> Result<()> {
        self.stop_audio();
        let snap = self.current_snapshot()?;
        let did = snap.project.active_draft_id.ok_or_else(|| {
            HumfolioError::new(
                ErrorCode::InvalidTransition,
                "no active draft for A/B compare",
            )
        })?;
        let draft = snap
            .drafts
            .iter()
            .find(|d| d.draft_id == did)
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "draft missing"))?;
        let mut excerpt = self.comparison_draft(draft);
        let Some(first) = excerpt.notes.first() else {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "no note selected",
            ));
        };
        let target_id = first.event_id.clone();
        let start = first.onset_tick;
        let end = excerpt
            .notes
            .last()
            .and_then(|n| n.end_tick())
            .unwrap_or(start);
        let mut sources = excerpt
            .notes
            .iter()
            .filter_map(|note| note.source_frame_range);
        let (lo, hi) = sources
            .next()
            .map(|first| sources.fold(first, |(a, b), (c, d)| (a.min(c), b.max(d))))
            .ok_or_else(|| {
                HumfolioError::new(ErrorCode::ClipRange, "No original audio for inserted notes")
            })?;
        let prep = self
            .active_prepared_clip
            .as_ref()
            .ok_or_else(|| HumfolioError::new(ErrorCode::ClipRange, "no vocal clip loaded"))?;
        let channels = usize::from(prep.source_clip.channels.max(1));
        let frames = prep.clip_pcm_48k.len() / channels;
        let pad = (SAMPLE_RATE * 60 / u64::from(draft.bpm.max(50))) as usize;
        let lo = (lo as usize).saturating_sub(pad).min(frames);
        let hi = (hi as usize).saturating_add(pad).min(frames);
        let prep = Arc::clone(prep);
        let bank = self.active_sf2.clone();
        let end_tick = draft.notes.last().and_then(|n| n.end_tick()).unwrap_or(end);
        self.schedule_preview(move |control| {
            let vocal_seg = &prep.clip_pcm_48k[lo * channels..hi * channels];

            for n in &mut excerpt.notes {
                n.onset_tick -= start;
            }
            let mel = Melody::lock_from_draft(&excerpt, "ab_piano".into(), 0, 0)?;
            let piano = render_melody_only_offline(
                &mel,
                PlaybackMode::SteadyTempo,
                None,
                LeadTimbre::Piano,
                bank.as_deref(),
                None,
            )?;
            let combined = AudioPlayer::build_ab_compare_buffer_48k(
                vocal_seg,
                prep.source_clip.channels,
                &piano.stereo_interleaved,
                220,
            );
            control.checkpoint(95)?;
            let player = prepare(combined)?;
            Ok(Box::new(move |app| {
                player.activate()?;
                app.clock
                    .start_ab_compare(target_id, start, end - start, end_tick);
                app.session.ab_comparing = true;
                app.session.playing = false;
                app.player = Some(player);
                Ok(String::new())
            }))
        })
    }

    fn comparison_draft(&self, draft: &Draft) -> Draft {
        let id = self
            .session
            .selected_event_id
            .as_ref()
            .or_else(|| draft.notes.first().map(|n| &n.event_id));
        let mut excerpt = draft.clone();
        excerpt
            .notes
            .retain(|n| Some(&n.event_id) == id || self.multi_selected_ids.contains(&n.event_id));
        excerpt
    }

    pub fn stop_audio(&mut self) {
        self.cancel_preview_job();
        if let Some(p) = self.player.take() {
            p.stop();
        }
        self.playback_position = PlaybackPosition::NoScore;
        self.playback_origin_sec = 0.0;
        self.clock.stop();
        self.session.playing = false;
        self.session.ab_comparing = false;
    }
}
