#![forbid(unsafe_code)]

//! Interactive pointer, playhead, async job, and `FollowVocal` tap-beat helpers on `AppController`.

use humfolio_core::quantize::{
    covers_follow_vocal, fit_tapped_anchors, fit_vocal_anchors, QuantizeOptions,
};
use humfolio_core::{
    BeatMap, EditOp, ErrorCode, HumfolioError, JobState, Melody, Meter, OriginKind, PlaybackMode,
    Result, ScoreNote, SAMPLE_RATE, TICKS_PER_QUARTER,
};
use humfolio_media::prepare_clip_selection;
use uuid::Uuid;

use crate::async_job::{spawn_analyze_job, ActiveAsyncJob, AnalyzeJobRequest, JobStatusView};
use crate::state::{AppController, StepPage};
use crate::workflow::{f32_slice_to_bytes, new_req};

impl AppController {
    /// Live playhead position in score ticks (derived from `AudioPlayer::current_frame_48k()`).
    pub fn playhead_tick(&self) -> Option<u64> {
        if !self.is_playing_audio() {
            return None;
        }
        let sec = self.playhead_sec();
        let bpm = self
            .current_snapshot()
            .ok()
            .and_then(|s| {
                s.project
                    .active_melody_id
                    .as_deref()
                    .and_then(|mid| s.melodies.iter().find(|m| m.melody_id() == mid))
                    .map(Melody::bpm)
                    .or_else(|| {
                        s.project
                            .active_draft_id
                            .as_deref()
                            .and_then(|did| s.drafts.iter().find(|d| d.draft_id == did))
                            .map(|d| d.bpm)
                    })
            })
            .unwrap_or(self.selected_bpm)
            .max(50);
        Some((sec * f64::from(bpm) * (TICKS_PER_QUARTER as f64) / 60.0).round() as u64)
    }

    pub fn has_active_job(&self) -> bool {
        self.active_job.is_some()
    }

    pub fn active_job_view(&self) -> Option<JobStatusView> {
        self.active_job.as_ref().map(ActiveAsyncJob::snapshot)
    }

    pub(crate) fn count_in_meter(&self) -> Meter {
        self.selected_meter.unwrap_or(Meter::FourFour)
    }

    pub fn recording_meter(&self) -> Option<Meter> {
        if self.preroll_enabled {
            Some(self.count_in_meter())
        } else {
            self.selected_meter
        }
    }

    /// Freeze the same explicit settings for job submission and quantization.
    /// Tapping sets tempo only. The count-in also supplies a bar length.
    pub(crate) fn analysis_options(&self) -> QuantizeOptions {
        QuantizeOptions {
            override_bpm: (self.tap_timestamps_ms.len() >= 4 || self.preroll_enabled)
                .then_some(self.selected_bpm),
            override_meter: self.recording_meter(),
            allow_sixteenth_grid: true,
            ..Default::default()
        }
    }

    /// Start non-blocking background transcription of the trimmed clip selection (`JobDialog`).
    pub fn start_analyze_async(&mut self, title: Option<&str>) -> Result<()> {
        if self.active_job.is_some() {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "another analysis job is already running",
            ));
        }
        let decoded = self.active_decoded.as_ref().ok_or_else(|| {
            HumfolioError::new(
                ErrorCode::ClipRange,
                "load or record audio before analyzing",
            )
        })?;
        let start_frame = (self.trim_start_sec.max(0.0) * SAMPLE_RATE as f64).round() as u64;
        let end_frame = (self.trim_end_sec.max(0.0) * SAMPLE_RATE as f64)
            .round()
            .min(decoded.frame_count as f64) as u64;
        let prj = self.service.create_project(&new_req(), title)?;
        let pid = prj.project_id;
        let clip_id = format!("clip_{}", Uuid::new_v4().simple());
        let prep = prepare_clip_selection(
            decoded,
            &pid,
            &clip_id,
            start_frame,
            end_frame,
            if self.active_source_path.is_some() {
                OriginKind::Imported
            } else {
                OriginKind::Recorded
            },
            1,
        )?;
        let clip_bytes = f32_slice_to_bytes(&prep.clip_pcm_48k);
        let (_, rev2) = self.service.commit_clip(
            &new_req(),
            &pid,
            prj.rev,
            prep.source_clip.clone(),
            &clip_bytes,
        )?;
        let options = self.analysis_options();
        let job = self.service.submit_analyze(
            &new_req(),
            &pid,
            rev2,
            &clip_id,
            options.override_bpm,
            options.override_meter,
        )?;
        self.service.mark_job_running(&job.job_id, 0.15)?;
        let draft_id = format!("dft_{}", Uuid::new_v4().simple());
        let label = format!("Analyzing ({:.1}s)…", prep.source_clip.duration_sec());
        self.active_job = Some(spawn_analyze_job(AnalyzeJobRequest {
            label,
            project_id: pid,
            job_id: job.job_id,
            clip_id,
            draft_id,
            prep,
            options,
            sensitivity: self.transcription_sensitivity,
        }));
        Ok(())
    }

    /// Poll an in-flight background job; commits completed draft atomically when finished.
    pub fn poll_async_job(&mut self) -> Option<Result<String>> {
        let result = self.active_job.as_ref()?.try_poll()?;
        let job = self.active_job.take()?;
        let completed = result.and_then(|payload| {
            let event = self
                .service
                .complete_analyze_job(&job.job_id, payload.draft)?;
            if event.state != JobState::Succeeded {
                return Err(HumfolioError::new(
                    event.error_code.unwrap_or(ErrorCode::InvalidTransition),
                    "Analysis was cancelled or superseded",
                ));
            }
            Ok((event.project_id, payload.prep))
        });
        match completed {
            Ok((project_id, prep)) => {
                self.detach_project();
                self.active_project_id = Some(project_id.clone());
                self.active_prepared_clip = Some(prep);
                self.step = StepPage::Edit;
                Some(Ok(project_id))
            }
            Err(err) => {
                self.record_error(&err);
                if let Err(failure) = self.service.fail_job(&job.job_id, err.code) {
                    self.record_error(&failure);
                    return Some(Err(failure));
                }
                Some(Err(err))
            }
        }
    }

    /// Cancel in the service before dropping the receiver, including any queued result.
    pub fn cancel_async_job(&mut self) -> Result<()> {
        if let Some(job) = self.active_job.as_ref() {
            let record = self.service.cancel_job(&job.job_id)?;
            if record.state != JobState::Cancelled {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    "Analysis is no longer cancellable",
                ));
            }
            job.request_cancel();
            self.active_job = None;
        }
        Ok(())
    }

    /// Snap the nearest waveform trim handle (`start` or `end`) to `ratio` in `0.0..=1.0`.
    pub fn apply_wave_click_trim(&mut self, ratio: f64) {
        let total = self
            .active_decoded
            .as_ref()
            .map_or(20.0, |d| d.frame_count as f64 / SAMPLE_RATE as f64);
        let t = (ratio.clamp(0.0, 1.0) * total).clamp(0.0, total);
        let d_start = (t - self.trim_start_sec).abs();
        let d_end = (t - self.trim_end_sec).abs();
        if d_start <= d_end {
            let max_s = (self.trim_end_sec - 5.0).max(0.0);
            self.trim_start_sec = t.min(max_s);
        } else {
            let min_e = (self.trim_start_sec + 5.0).min(total);
            self.trim_end_sec = t.max(min_e);
        }
    }

    pub fn select_note(&mut self, id: &str) {
        self.session.selected_event_id = Some(id.to_owned());
        self.multi_selected_ids.clear();
        self.multi_selected_ids.insert(id.to_owned());
    }

    /// Extend in score order (event IDs are not ordered by time). Keep the original
    /// anchor so the next Shift-click can shrink the range or reverse direction.
    pub fn extend_note_selection(&mut self, notes: &[ScoreNote], target: usize) {
        let Some(hit) = notes.get(target) else {
            return;
        };
        let Some(anchor) = notes
            .iter()
            .position(|n| Some(&n.event_id) == self.session.selected_event_id.as_ref())
        else {
            self.select_note(&hit.event_id);
            return;
        };
        self.multi_selected_ids = notes[anchor.min(target)..=anchor.max(target)]
            .iter()
            .map(|n| n.event_id.clone())
            .collect();
    }

    /// Plain clicks never change the music. Insertion is a separate gesture.
    pub fn select_score_note(
        &mut self,
        x_ratio: f64,
        visible_range: (u64, u64),
    ) -> Result<Option<String>> {
        self.score_pointer(x_ratio, None, visible_range)
    }

    /// Shift-click extends the selection over notes or inserts on an empty rest.
    pub fn handle_score_pointer_click(
        &mut self,
        x_ratio: f64,
        y_ratio: f64,
        visible_range: (u64, u64),
    ) -> Result<Option<String>> {
        self.score_pointer(x_ratio, Some(y_ratio), visible_range)
    }

    fn score_pointer(
        &mut self,
        x_ratio: f64,
        insert_y: Option<f64>,
        visible_range: (u64, u64),
    ) -> Result<Option<String>> {
        let snap = self.current_snapshot()?;
        let did =
            snap.project.active_draft_id.as_deref().ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "no active draft")
            })?;
        let draft = snap
            .drafts
            .iter()
            .find(|d| d.draft_id == did)
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "draft missing"))?;
        let (v_start, v_end) = visible_range;
        let span = v_end.saturating_sub(v_start).max(draft.meter.bar_ticks()) as f64;
        let click_tick = v_start + (x_ratio.clamp(0.0, 1.0) * span).round() as u64;

        if let Some(index) = draft
            .notes
            .iter()
            .position(|n| click_tick >= n.onset_tick && click_tick < n.onset_tick + n.duration_tick)
        {
            if insert_y.is_some() {
                self.extend_note_selection(&draft.notes, index);
            } else {
                self.select_note(&draft.notes[index].event_id);
            }
            return Ok(self.session.selected_event_id.clone());
        }

        let Some(y_ratio) = insert_y else {
            return Ok(None);
        };
        let grid_tick = (click_tick / TICKS_PER_QUARTER) * TICKS_PER_QUARTER;
        let min_p = draft
            .notes
            .iter()
            .map(|n| n.pitch)
            .min()
            .unwrap_or(55)
            .saturating_sub(4);
        let max_p = draft
            .notes
            .iter()
            .map(|n| n.pitch)
            .max()
            .unwrap_or(76)
            .saturating_add(4)
            .max(min_p + 12);
        let pitch_span = f64::from(max_p - min_p).max(12.0);
        let raw_p = f64::from(max_p) - y_ratio.clamp(0.0, 1.0) * pitch_span;
        let pitch = raw_p.round().clamp(0.0, 127.0) as u8;
        let suffix: String = Uuid::new_v4()
            .simple()
            .to_string()
            .chars()
            .take(6)
            .collect();
        let new_id = format!("ins_{suffix}");
        self.apply_edit(EditOp::InsertNote {
            event_id: new_id,
            onset_tick: grid_tick,
            duration_tick: TICKS_PER_QUARTER,
            pitch,
        })?;
        self.select_note(&format!("ins_{suffix}"));
        Ok(self.session.selected_event_id.clone())
    }

    /// Fit alternate vocal onsets and check against the remaining observations.
    pub fn auto_align_beat_map_from_melody(&mut self) -> Result<BeatMap> {
        self.align_vocal(None)
    }

    /// Use tapped bar intervals and validate them against independent vocal onsets.
    pub fn commit_beat_map_from_taps(&mut self, tap_times_ms: &[u64]) -> Result<BeatMap> {
        self.align_vocal(Some(tap_times_ms))
    }

    fn align_vocal(&mut self, taps: Option<&[u64]>) -> Result<BeatMap> {
        let snap = self.current_snapshot()?;
        let mel = snap
            .melodies
            .iter()
            .find(|m| Some(m.melody_id()) == snap.project.active_melody_id.as_deref())
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "no locked melody"))?;
        let (anchors, residual) = match taps {
            Some(times) => fit_tapped_anchors(mel, times)?,
            None => fit_vocal_anchors(mel.notes(), mel.meter(), mel.pickup_ticks(), mel.bpm()),
        };
        let candidate = BeatMap::new(
            String::new(),
            snap.project.project_id.clone(),
            mel.melody_id().to_string(),
            anchors.clone(),
            residual,
            0,
        )?;
        let arrangement = snap
            .arrangements
            .iter()
            .find(|a| Some(&a.arrangement_id) == snap.project.active_arrangement_id.as_ref());
        let covers = covers_follow_vocal(&candidate, mel, arrangement);
        if !covers && candidate.is_reliable_for(mel.melody_id()) {
            return Err(HumfolioError::new(
                ErrorCode::InvalidBeatMap,
                "Alignment does not cover the arrangement. Use steady tempo.",
            ));
        }
        let (saved, _) = self.service.update_beat_map(
            &new_req(),
            &snap.project.project_id,
            snap.project.rev,
            mel.melody_id(),
            anchors,
            residual,
        )?;
        self.stop_audio();
        self.playback_mode = if covers {
            PlaybackMode::FollowVocal
        } else {
            PlaybackMode::SteadyTempo
        };
        Ok(saved)
    }
}
