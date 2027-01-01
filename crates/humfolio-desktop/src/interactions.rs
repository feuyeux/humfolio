#![forbid(unsafe_code)]

//! Interactive pointer, playhead, async job, and `FollowVocal` tap-beat helpers on `AppController`.

use humfolio_core::quantize::{
    covers_follow_vocal, fit_tapped_anchors, fit_vocal_anchors, QuantizeOptions,
};
use humfolio_core::{
    BeatMap, EditOp, ErrorCode, HumfolioError, Meter, PlaybackMode, Result, ScoreNote, SAMPLE_RATE,
    TICKS_PER_QUARTER,
};

use uuid::Uuid;

use crate::state::AppController;
use crate::workflow::new_req;

impl AppController {
    /// Live playhead position in score ticks (derived from `AudioPlayer::current_frame_48k()`).
    pub fn playhead_tick(&self) -> Option<u64> {
        if !self.is_playing_audio() {
            return None;
        }
        let frame = self.player.as_ref()?.current_frame_48k();
        self.playback_position.tick(frame)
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
        let row = (220. * y_ratio - 12.) / 196.;
        let raw_p = f64::from(max_p) - row.clamp(0.0, 1.0) * pitch_span;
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
