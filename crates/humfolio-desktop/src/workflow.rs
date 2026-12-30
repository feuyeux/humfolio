#![forbid(unsafe_code)]

//! Creation workflow commands on `AppController`: import/analyze, score edits, arrangement
//! generation, single-bar chord swap, mixer control, version switching, and atomic exports.

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use humfolio_core::arrange::{
    generate_arrangement_with_options, swap_bar_chord_with_alternative, ArrangeOptions,
    ArrangeParams,
};
use humfolio_core::quantize::{quantize_raw_notes, QuantizeOptions};
use humfolio_core::{
    default_instrumentation_for_style, Arrangement, DoubtReason, Draft, EditOp, ErrorCode,
    HumfolioError, KeySignature, Melody, Meter, OriginKind, RawNote, Result, ScoreNote, Style,
    TrackRole, SAMPLE_RATE,
};
use humfolio_infer::{ModelConfig, WorkerRequest};
use humfolio_media::{
    build_waveform_summary, decode_file_to_48k, prepare_clip_selection, DecodedAudio, PreparedClip,
};
use humfolio_project::ArrangeRequest;
use uuid::Uuid;

use crate::arrange_ops::arrangement_is_distinct;
use crate::state::{AppController, StepPage};

pub(crate) fn creation_time() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl AppController {
    /// Commit a new source only after capture or decoding has succeeded.
    pub(crate) fn detach_project(&mut self) {
        self.stop_audio();
        self.active_project_id = None;
        self.active_prepared_clip = None;
        self.session = Default::default();
        self.multi_selected_ids.clear();
        self.pinned_bars.clear();
        self.selected_bar = 1;
        self.variation_counter = 1;
        self.playback_mode = humfolio_core::PlaybackMode::SteadyTempo;
        self.recording_feedback = Default::default();
    }

    /// The arrangement screen is also the instrument picker. Entering it does
    /// not lock the draft or generate an arrangement.
    pub fn navigate(&mut self, page: StepPage) -> Result<()> {
        if self.is_recording() || self.has_active_job() {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "Finish recording or analysis first",
            ));
        }
        self.stop_audio();
        if page != StepPage::Record {
            let snap = self.current_snapshot()?;
            let p = &snap.project;
            let locked = p.status == humfolio_core::ProjectStatus::Locked;
            let has_notes = snap
                .drafts
                .iter()
                .any(|d| Some(&d.draft_id) == p.active_draft_id.as_ref() && !d.notes.is_empty());
            match page {
                StepPage::Edit if locked => {
                    self.fork_draft_from_active()?;
                }
                StepPage::Edit if p.active_draft_id.is_none() => {
                    return Err(HumfolioError::new(
                        ErrorCode::InvalidTransition,
                        "No melody to edit",
                    ))
                }
                StepPage::Arrange if !locked && !has_notes => {
                    return Err(HumfolioError::new(
                        ErrorCode::InvalidTransition,
                        "No notes to arrange",
                    ))
                }
                StepPage::Export if !locked || p.active_arrangement_id.is_none() => {
                    return Err(HumfolioError::new(
                        ErrorCode::InvalidTransition,
                        "Generate an arrangement first",
                    ))
                }
                _ => {}
            }
        }
        self.step = page;
        Ok(())
    }

    pub fn set_lead_timbre(&mut self, timbre: humfolio_core::LeadTimbre) -> Result<()> {
        self.stop_audio();
        let p = self.current_snapshot()?.project;
        if p.active_arrangement_id.is_some() {
            self.service.set_lead_timbre(&p.project_id, timbre)?;
        }
        self.lead_timbre = timbre;
        Ok(())
    }

    pub(crate) fn restore_mix_settings(&mut self, arr: &Arrangement) {
        self.active_style = arr.style;
        self.arrange_density = arr.density;
        self.harmony_flavor = arr.harmony_flavor;
        self.lead_timbre = arr.lead_timbre;
        let specs = arr.backing_specs();
        let default_specs = default_instrumentation_for_style(arr.style);
        self.custom_instrumentation = if specs.is_empty() || specs == default_specs {
            None
        } else {
            Some(specs)
        };
        self.pinned_bars.clone_from(&arr.fixed_bars);
        self.selected_bar = 1;
        self.playback_mode = humfolio_core::PlaybackMode::SteadyTempo;
    }

    pub fn generate_song(&mut self, style: Style, seed: u64) -> Result<Arrangement> {
        self.stop_audio();
        let snap = self.current_snapshot()?;
        if snap.project.status == humfolio_core::ProjectStatus::Drafted {
            self.lock_and_arrange(style, seed).map(|(_, arr)| arr)
        } else if snap.project.active_arrangement_id.is_some() && self.active_style == style {
            self.regenerate_arrangement(seed)
        } else {
            self.switch_arrange_style(style, seed)
        }
    }

    /// Load an external audio file for trimming preview (keeps previous workspace on error, `01 R02`).
    pub fn load_file_for_trim(&mut self, path: &Path) -> Result<f64> {
        let decoded = decode_file_to_48k(path, true)?;
        self.detach_project();
        self.step = StepPage::Record;
        let dur = decoded.frame_count as f64 / SAMPLE_RATE as f64;
        self.active_waveform = Some(build_waveform_summary(
            &decoded.interleaved,
            usize::from(decoded.channels),
            120,
        ));
        self.trim_start_sec = 0.0;
        self.trim_end_sec = dur.min(120.0);
        self.active_decoded = Some(decoded);
        self.active_prepared_clip = None;
        self.active_source_path = Some(path.to_path_buf());
        self.waveform_source_label = path.file_name().and_then(|s| s.to_str()).map_or_else(
            || format!("audio ({dur:.1}s)"),
            |n| format!("{n} ({dur:.1}s)"),
        );
        Ok(dur)
    }

    fn run_transcription(
        &mut self,
        prep: &PreparedClip,
        source_path: Option<&Path>,
        project_id: &str,
        clip_id: &str,
        start_frame: u64,
        end_frame: u64,
    ) -> Result<Vec<RawNote>> {
        if let (Some(path), Some(client)) = (source_path, self.subprocess_worker.as_mut()) {
            let req = WorkerRequest {
                audio_path: path.to_path_buf(),
                project_id: project_id.to_string(),
                clip_id: clip_id.to_string(),
                start_frame,
                end_frame,
            };
            if let Ok(out) = client.transcribe_file(&req) {
                return Ok(out.raw_notes);
            }
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let inferred = self
            .worker
            .run_isolated(prep.clone(), ModelConfig::default(), cancel)?;
        Ok(inferred.raw_notes)
    }

    /// Analyze currently loaded & trimmed clip (`active_decoded[trim_start..trim_end]`).
    pub fn analyze_loaded_selection(&mut self, title: Option<&str>) -> Result<String> {
        let decoded = self.active_decoded.clone().ok_or_else(|| {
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
        let pid = prj.project_id.clone();
        let clip_id = format!("clip_{}", Uuid::new_v4().simple());
        let prep = prepare_clip_selection(
            &decoded,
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
        let job = self.service.submit_analyze(
            &new_req(),
            &pid,
            rev2,
            &clip_id,
            self.tempo_override(),
            Some(self.selected_meter),
        )?;
        self.service.mark_job_running(&job.job_id, 0.4)?;
        let src_path = self.active_source_path.clone();
        let raw_notes = self.run_transcription(
            &prep,
            src_path.as_deref(),
            &pid,
            &clip_id,
            start_frame,
            end_frame,
        )?;
        let draft_id = format!("dft_{}", Uuid::new_v4().simple());
        let opts = QuantizeOptions {
            override_bpm: self.tempo_override(),
            allow_sixteenth_grid: true,
            override_meter: Some(self.selected_meter),
            ..Default::default()
        };
        let q = quantize_raw_notes(&pid, &draft_id, &clip_id, &raw_notes, &opts)?;
        self.service.complete_analyze_job(&job.job_id, q.draft)?;
        self.detach_project();
        self.active_project_id = Some(pid.clone());
        self.active_prepared_clip = Some(prep);
        self.step = StepPage::Edit;
        Ok(pid)
    }

    /// Load the reproducible 8-bar built-in demo (`03 §1` / `§6`: 6th note `onset=2400, dur=480, pitch=68` flagged).
    pub fn load_builtin_demo(&mut self) -> Result<String> {
        let title = self.catalog().demo_title;
        let prj = self.service.create_project(&new_req(), Some(title))?;
        let pid = prj.project_id.clone();

        let total_frames = 20 * SAMPLE_RATE;
        let mut pcm = vec![0.0f32; total_frames as usize];
        let notes_spec = demo_notes();
        for n in &notes_spec {
            let hz = 440.0
                * 2.0f64
                    .powf((f64::from(if n.event_id == "n6" { 67 } else { n.pitch }) - 69.0) / 12.0);
            let s_f = (n.onset_tick * SAMPLE_RATE * 60 / (480 * 96)) as usize;
            let e_f = ((n.onset_tick + n.duration_tick) * SAMPLE_RATE * 60 / (480 * 96))
                .min(total_frames) as usize;
            for (k, slot) in pcm[s_f..e_f].iter_mut().enumerate() {
                let t = k as f64 / SAMPLE_RATE as f64;
                *slot = (0.32 * (std::f64::consts::TAU * hz * t).sin()) as f32;
            }
        }
        let decoded = DecodedAudio {
            sample_rate: SAMPLE_RATE,
            channels: 1,
            interleaved: pcm,
            frame_count: total_frames,
        };
        self.active_waveform = Some(build_waveform_summary(&decoded.interleaved, 1, 120));
        self.waveform_source_label = format!("{title} (20.0s)");
        self.trim_start_sec = 0.0;
        self.trim_end_sec = 20.0;
        let prep = prepare_clip_selection(
            &decoded,
            &pid,
            "clip_demo",
            0,
            total_frames,
            OriginKind::Imported,
            1,
        )?;
        self.active_decoded = Some(decoded);
        self.active_source_path = None;
        let clip_bytes = f32_slice_to_bytes(&prep.clip_pcm_48k);
        let (_, rev2) = self.service.commit_clip(
            &new_req(),
            &pid,
            prj.rev,
            prep.source_clip.clone(),
            &clip_bytes,
        )?;

        let job = self.service.submit_analyze(
            &new_req(),
            &pid,
            rev2,
            "clip_demo",
            Some(96),
            Some(Meter::FourFour),
        )?;
        self.service.mark_job_running(&job.job_id, 0.5)?;
        let draft = Draft {
            draft_id: "draft_demo".into(),
            project_id: pid.clone(),
            draft_rev: 1,
            base_melody_id: None,
            clip_id: "clip_demo".into(),
            meter: Meter::FourFour,
            bpm: 96,
            key_sig: KeySignature::C_MAJOR,
            pickup_ticks: 0,
            has_beat_grid: true,
            notes: notes_spec,
            manual_edit_ids: Vec::new(),
        };
        self.service.complete_analyze_job(&job.job_id, draft)?;

        self.detach_project();
        self.active_project_id = Some(pid.clone());
        self.active_prepared_clip = Some(prep);
        self.selected_bpm = 96;
        self.selected_meter = Meter::FourFour;
        self.select_note("n6");
        self.step = StepPage::Edit;
        Ok(pid)
    }

    /// Import an external audio file (WAV/MP3/M4A), slice `[start_sec, end_sec)`, transcribe & quantize (`A01`).
    pub fn import_and_analyze_file(
        &mut self,
        path: &Path,
        start_sec: f64,
        end_sec: f64,
        opts: &QuantizeOptions,
    ) -> Result<String> {
        let decoded = decode_file_to_48k(path, true)?;
        let start_frame = (start_sec.max(0.0) * SAMPLE_RATE as f64).round() as u64;
        let end_frame = (end_sec.max(0.0) * SAMPLE_RATE as f64)
            .round()
            .min(decoded.frame_count as f64) as u64;

        let title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Imported");
        let prj = self.service.create_project(&new_req(), Some(title))?;
        let pid = prj.project_id.clone();
        let clip_id = format!("clip_{}", Uuid::new_v4().simple());
        let prep = prepare_clip_selection(
            &decoded,
            &pid,
            &clip_id,
            start_frame,
            end_frame,
            OriginKind::Imported,
            1,
        )?;
        self.active_waveform = Some(build_waveform_summary(
            &decoded.interleaved,
            usize::from(decoded.channels),
            120,
        ));
        self.active_decoded = Some(decoded);
        self.active_source_path = Some(path.to_path_buf());
        let clip_bytes = f32_slice_to_bytes(&prep.clip_pcm_48k);
        let (_, rev2) = self.service.commit_clip(
            &new_req(),
            &pid,
            prj.rev,
            prep.source_clip.clone(),
            &clip_bytes,
        )?;

        let job = self.service.submit_analyze(
            &new_req(),
            &pid,
            rev2,
            &clip_id,
            opts.override_bpm,
            opts.override_meter,
        )?;
        self.service.mark_job_running(&job.job_id, 0.3)?;

        let raw_notes =
            self.run_transcription(&prep, Some(path), &pid, &clip_id, start_frame, end_frame)?;
        let draft_id = format!("dft_{}", Uuid::new_v4().simple());
        let q = quantize_raw_notes(&pid, &draft_id, &clip_id, &raw_notes, opts)?;
        self.service.complete_analyze_job(&job.job_id, q.draft)?;

        self.detach_project();
        self.active_project_id = Some(pid.clone());
        self.active_prepared_clip = Some(prep);
        self.step = StepPage::Edit;
        Ok(pid)
    }

    pub fn apply_edit(&mut self, op: EditOp) -> Result<u64> {
        self.stop_audio();
        let snap = self.current_snapshot()?;
        let draft_id = snap
            .project
            .active_draft_id
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "no active draft"))?;
        // BatchMergeNotes retains the earliest event, even for a backwards selection.
        let survivor = if let EditOp::BatchMergeNotes { event_ids } = &op {
            snap.drafts
                .iter()
                .find(|draft| draft.draft_id == draft_id)
                .and_then(|d| {
                    d.notes
                        .iter()
                        .find(|note| event_ids.contains(&note.event_id))
                })
                .map(|note| note.event_id.clone())
        } else {
            None
        };
        let reconcile = matches!(op, EditOp::Undo | EditOp::Redo | EditOp::DeleteNote { .. });
        let (_, new_rev) = self.service.apply_edits(
            &new_req(),
            &snap.project.project_id,
            snap.project.rev,
            &draft_id,
            op,
        )?;
        if let Some(id) = survivor {
            self.select_note(&id);
        } else if reconcile {
            let current = self.current_snapshot()?;
            let selected = current
                .drafts
                .iter()
                .find(|d| d.draft_id == draft_id)
                .and_then(|d| {
                    d.notes
                        .iter()
                        .find(|n| Some(&n.event_id) == self.session.selected_event_id.as_ref())
                });
            if let Some(note) = selected {
                self.select_note(&note.event_id);
            } else {
                self.session.selected_event_id = None;
                self.multi_selected_ids.clear();
            }
        }
        Ok(new_rev)
    }

    /// Move selection to the previous (`delta < 0`) or next (`delta > 0`) note in the active draft.
    pub fn select_adjacent_note(&mut self, delta: isize) -> Option<String> {
        let snap = self.current_snapshot().ok()?;
        let did = snap.project.active_draft_id.as_deref()?;
        let draft = snap.drafts.iter().find(|d| d.draft_id == did)?;
        if draft.notes.is_empty() {
            return None;
        }
        let cur_idx = self
            .session
            .selected_event_id
            .as_deref()
            .and_then(|id| draft.notes.iter().position(|n| n.event_id == id));
        let last = draft.notes.len().saturating_sub(1);
        let next_idx = if let Some(cur_idx) = cur_idx {
            if delta < 0 {
                cur_idx.saturating_sub(delta.unsigned_abs())
            } else {
                cur_idx.saturating_add(delta as usize).min(last)
            }
        } else {
            0
        };
        let next_id = draft.notes[next_idx].event_id.clone();
        self.select_note(&next_id);
        Some(next_id)
    }

    pub fn lock_and_arrange(&mut self, style: Style, seed: u64) -> Result<(Melody, Arrangement)> {
        if style != self.active_style {
            self.custom_instrumentation = None;
        }
        let snap = self.current_snapshot()?;
        let pid = snap.project.project_id.clone();
        let draft_id = snap.project.active_draft_id.ok_or_else(|| {
            HumfolioError::new(ErrorCode::InvalidTransition, "no active draft to lock")
        })?;
        let (mel, rev_locked) =
            self.service
                .lock_melody(&new_req(), &pid, snap.project.rev, &draft_id)?;
        let arr =
            self.run_arrange_for_locked(&pid, rev_locked, &mel, style, seed, vec![], vec![], None)?;
        self.active_style = style;
        self.variation_counter = 1;
        self.pinned_bars.clear();
        self.step = StepPage::Arrange;
        Ok((mel, arr))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the command parameters mirror the normative arrange request fields"
    )]
    pub fn run_arrange_for_locked(
        &mut self,
        project_id: &str,
        base_rev: u64,
        melody: &Melody,
        style: Style,
        seed: u64,
        fixed_bars: Vec<u32>,
        target_bars: Vec<u32>,
        parent: Option<&Arrangement>,
    ) -> Result<Arrangement> {
        let req = ArrangeRequest {
            request_id: new_req(),
            base_rev,
            melody_id: melody.melody_id().to_string(),
            style,
            seed,
            fixed_bars: fixed_bars.clone(),
            target_bars: target_bars.clone(),
            parent_arrangement_id: parent.map(|p| p.arrangement_id.clone()),
        };
        let job = self.service.submit_arrange(project_id, req)?;
        self.service.mark_job_running(&job.job_id, 0.5)?;
        let arr_id = format!("arr_{}", Uuid::new_v4().simple());
        let opts = ArrangeOptions {
            density: self.arrange_density,
            harmony_flavor: self.harmony_flavor,
            instrumentation: self.custom_instrumentation.clone(),
        };
        let mut arr = generate_arrangement_with_options(
            melody,
            &ArrangeParams {
                arrangement_id: arr_id,
                style,
                seed,
                fixed_bars,
                target_bars,
                parent,
                created_at: creation_time(),
            },
            &opts,
        )?;
        arr.lead_timbre = self.lead_timbre;
        self.service
            .complete_arrange_job(&job.job_id, arr.clone(), melody.notes())?;
        Ok(arr)
    }

    /// Switch arrangement style cleanly (loads style's curated band) and preserves pinned chords.
    pub fn switch_arrange_style(&mut self, style: Style, seed: u64) -> Result<Arrangement> {
        let snap = self.current_snapshot()?;
        let pid = snap.project.project_id.clone();
        let mel_id =
            snap.project.active_melody_id.clone().ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "no locked melody")
            })?;
        let mel = snap
            .melodies
            .iter()
            .find(|m| m.melody_id() == mel_id)
            .cloned()
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "melody missing"))?;
        let parent = if self.pinned_bars.is_empty() {
            None
        } else {
            snap.project
                .active_arrangement_id
                .as_deref()
                .and_then(|aid| snap.arrangements.iter().find(|a| a.arrangement_id == aid))
                .cloned()
        };
        let prev_custom = self.custom_instrumentation.take();
        let arr = match self.run_arrange_for_locked(
            &pid,
            snap.project.rev,
            &mel,
            style,
            seed,
            self.pinned_bars.clone(),
            vec![],
            parent.as_ref(),
        ) {
            Ok(a) => a,
            Err(e) => {
                self.custom_instrumentation = prev_custom;
                return Err(e);
            }
        };
        self.active_style = style;
        self.variation_counter = 1;
        Ok(arr)
    }

    /// Re-generate the active arrangement with guaranteed audible/visual variation on unpinned bars,
    /// keeping custom instrumentation, harmony flavor, density, and pinned bars intact.
    pub fn regenerate_arrangement(&mut self, seed: u64) -> Result<Arrangement> {
        let snap = self.current_snapshot()?;
        let pid = snap.project.project_id.clone();
        let mel_id =
            snap.project.active_melody_id.clone().ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "no locked melody")
            })?;
        let mel = snap
            .melodies
            .iter()
            .find(|m| m.melody_id() == mel_id)
            .cloned()
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "melody missing"))?;
        let parent = snap
            .project
            .active_arrangement_id
            .as_deref()
            .and_then(|aid| snap.arrangements.iter().find(|a| a.arrangement_id == aid))
            .cloned();
        let target_bars = if !self.pinned_bars.is_empty()
            && parent
                .as_ref()
                .is_some_and(|p| p.style == self.active_style)
        {
            let total = parent.as_ref().map_or(0usize, |p| p.chords.len());
            let unpinned: Vec<u32> = (1..=total as u32)
                .filter(|b| !self.pinned_bars.contains(b))
                .collect();
            if unpinned.is_empty() && total > 0 {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    "All bars are pinned; unpin at least one bar to generate a new variation",
                ));
            }
            unpinned
        } else {
            vec![]
        };
        let use_parent = if target_bars.is_empty() {
            None
        } else {
            parent.as_ref()
        };

        // Pick a deterministic seed that produces a genuinely distinct variation from `parent`
        let mut chosen_seed = seed;
        if let Some(ref prev_arr) = parent {
            let opts = ArrangeOptions {
                density: self.arrange_density,
                harmony_flavor: self.harmony_flavor,
                instrumentation: self.custom_instrumentation.clone(),
            };
            for attempt in 0..8u64 {
                let candidate_seed = seed.wrapping_add(attempt.wrapping_mul(0x9e37_79b9_7f4a_7c15));
                if let Ok(probe) = generate_arrangement_with_options(
                    &mel,
                    &ArrangeParams {
                        arrangement_id: "probe".into(),
                        style: self.active_style,
                        seed: candidate_seed,
                        fixed_bars: self.pinned_bars.clone(),
                        target_bars: target_bars.clone(),
                        parent: use_parent,
                        created_at: 1,
                    },
                    &opts,
                ) {
                    if arrangement_is_distinct(prev_arr, &probe) {
                        chosen_seed = candidate_seed;
                        break;
                    }
                }
            }
        }

        let arr = self.run_arrange_for_locked(
            &pid,
            snap.project.rev,
            &mel,
            self.active_style,
            chosen_seed,
            self.pinned_bars.clone(),
            target_bars,
            use_parent,
        )?;
        self.variation_counter = self.variation_counter.saturating_add(1);
        Ok(arr)
    }

    /// Re-arrange only `target_bar` while preserving `pinned_bars` and all exterior bars (`01 R08 / T-S01`).
    pub fn rearrange_single_bar(&mut self, target_bar: u32, seed: u64) -> Result<Arrangement> {
        if self.pinned_bars.contains(&target_bar) {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "unpin the bar before rearranging",
            ));
        }
        self.stop_audio();
        let snap = self.current_snapshot()?;
        let pid = snap.project.project_id.clone();
        let mel_id =
            snap.project.active_melody_id.clone().ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "no locked melody")
            })?;
        let mel = snap
            .melodies
            .iter()
            .find(|m| m.melody_id() == mel_id)
            .cloned()
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "melody missing"))?;
        let parent = snap
            .project
            .active_arrangement_id
            .as_deref()
            .and_then(|aid| snap.arrangements.iter().find(|a| a.arrangement_id == aid))
            .cloned();
        let mut chosen_seed = seed;
        if let Some(ref prev_arr) = parent {
            let opts = ArrangeOptions {
                density: self.arrange_density,
                harmony_flavor: self.harmony_flavor,
                instrumentation: self.custom_instrumentation.clone(),
            };
            for attempt in 0..8u64 {
                let candidate_seed = seed.wrapping_add(attempt.wrapping_mul(0x9e37_79b9_7f4a_7c15));
                if let Ok(probe) = generate_arrangement_with_options(
                    &mel,
                    &ArrangeParams {
                        arrangement_id: "probe".into(),
                        style: self.active_style,
                        seed: candidate_seed,
                        fixed_bars: self.pinned_bars.clone(),
                        target_bars: vec![target_bar],
                        parent: Some(prev_arr),
                        created_at: 1,
                    },
                    &opts,
                ) {
                    if arrangement_is_distinct(prev_arr, &probe) {
                        chosen_seed = candidate_seed;
                        break;
                    }
                }
            }
        }
        self.run_arrange_for_locked(
            &pid,
            snap.project.rev,
            &mel,
            self.active_style,
            chosen_seed,
            self.pinned_bars.clone(),
            vec![target_bar],
            parent.as_ref(),
        )
    }

    /// Swap `bar_no`'s chord with its precomputed `alternative` while freezing all exterior bars (`01 R08 / I-01`).
    pub fn swap_bar_chord(&mut self, bar_no: u32) -> Result<Arrangement> {
        self.stop_audio();
        if self.pinned_bars.contains(&bar_no) {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                format!("bar {bar_no} is pinned; unpin before switching chord"),
            ));
        }
        let snap = self.current_snapshot()?;
        let pid = snap.project.project_id.clone();
        let mel_id =
            snap.project.active_melody_id.clone().ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "no locked melody")
            })?;
        let mel = snap
            .melodies
            .iter()
            .find(|m| m.melody_id() == mel_id)
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "melody missing"))?;
        let parent = snap
            .project
            .active_arrangement_id
            .as_deref()
            .and_then(|aid| snap.arrangements.iter().find(|a| a.arrangement_id == aid))
            .ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "no active arrangement")
            })?;
        let new_id = format!("arr_{}", Uuid::new_v4().simple());
        let swapped =
            swap_bar_chord_with_alternative(mel, parent, bar_no, new_id, creation_time())?;
        let (committed, _) = self
            .service
            .commit_arrangement_variant(&pid, swapped, mel.notes())?;
        Ok(committed)
    }

    /// Toggle whether `bar_no` is pinned (`fixedBars`) during subsequent local re-arrangement.
    pub fn toggle_pin_bar(&mut self, bar_no: u32) -> Result<()> {
        let pid = self
            .active_project_id
            .as_deref()
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "no active project"))?;
        self.pinned_bars = self.service.toggle_bar_pin(pid, bar_no)?;
        Ok(())
    }

    /// Toggle mute on a backing track inside the active arrangement (`I-01 / I-05`).
    pub fn toggle_backing_track_mute(&mut self, role: TrackRole) -> Result<Arrangement> {
        self.stop_audio();
        let snap = self.current_snapshot()?;
        let arr_id = snap
            .project
            .active_arrangement_id
            .as_deref()
            .ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "no active arrangement")
            })?;
        let (arr, _) =
            self.service
                .toggle_arrangement_track_mute(&snap.project.project_id, arr_id, role)?;
        Ok(arr)
    }

    /// Adjust gain (dB) on a backing track inside the active arrangement (`-24.0..=+6.0`).
    pub fn adjust_backing_track_gain(
        &mut self,
        role: TrackRole,
        delta_db: f32,
    ) -> Result<Arrangement> {
        self.stop_audio();
        let snap = self.current_snapshot()?;
        let arr_id = snap
            .project
            .active_arrangement_id
            .as_deref()
            .ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "no active arrangement")
            })?;
        let cur_gain = snap
            .arrangements
            .iter()
            .find(|a| a.arrangement_id == arr_id)
            .and_then(|a| a.tracks.iter().find(|t| t.role == role))
            .map_or(0.0, |t| t.gain_db);
        let (arr, _) = self.service.set_arrangement_track_gain(
            &snap.project.project_id,
            arr_id,
            role,
            cur_gain + delta_db,
        )?;
        Ok(arr)
    }

    /// Toggle favorite flag on the active arrangement (`01 R08`).
    pub fn toggle_active_arrangement_favorite(&mut self) -> Result<Arrangement> {
        let snap = self.current_snapshot()?;
        let arr_id = snap
            .project
            .active_arrangement_id
            .as_deref()
            .ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "no active arrangement")
            })?;
        let (arr, _) = self
            .service
            .toggle_arrangement_favorite(&snap.project.project_id, arr_id)?;
        Ok(arr)
    }

    /// Switch active arrangement by ID (e.g. from favorites list).
    pub fn select_arrangement(&mut self, arrangement_id: &str) -> Result<u64> {
        self.stop_audio();
        let snap = self.current_snapshot()?;
        let arrangement = snap
            .arrangements
            .iter()
            .find(|a| a.arrangement_id == arrangement_id);
        let rev = self
            .service
            .select_active_arrangement(&snap.project.project_id, arrangement_id)?;
        if let Some(arr) = arrangement {
            self.restore_mix_settings(arr);
        }
        Ok(rev)
    }

    /// Switch between locked melody versions (`v1 / v2`, `01 R07 / I-01`).
    pub fn select_melody_version(&mut self, melody_id: &str) -> Result<u64> {
        self.stop_audio();
        let snap = self.current_snapshot()?;
        let rev = self
            .service
            .select_active_melody(&snap.project.project_id, melody_id)?;
        self.pinned_bars.clear();
        self.playback_mode = humfolio_core::PlaybackMode::SteadyTempo;
        let snap = self.current_snapshot()?;
        if let Some(a) = snap
            .arrangements
            .iter()
            .find(|a| Some(&a.arrangement_id) == snap.project.active_arrangement_id.as_ref())
        {
            self.restore_mix_settings(a);
        }
        Ok(rev)
    }

    /// Fork an editable `Draft` from the active locked `Melody` and return to `Edit` step (`I-01`).
    pub fn fork_draft_from_active(&mut self) -> Result<Draft> {
        let snap = self.current_snapshot()?;
        let mel_id = snap.project.active_melody_id.ok_or_else(|| {
            HumfolioError::new(ErrorCode::InvalidTransition, "no locked melody to fork")
        })?;
        let (draft, _) = self.service.fork_draft(
            &new_req(),
            &snap.project.project_id,
            snap.project.rev,
            &mel_id,
        )?;
        self.pinned_bars.clear();
        self.selected_bar = 1;
        self.variation_counter = 1;
        self.playback_mode = humfolio_core::PlaybackMode::SteadyTempo;
        self.session.selected_event_id = None;
        self.multi_selected_ids.clear();
        self.step = StepPage::Edit;
        Ok(draft)
    }
}

pub(crate) fn demo_notes() -> Vec<ScoreNote> {
    let data: &[(u8, u64, u64)] = &[
        (64, 0, 480),
        (67, 480, 480),
        (69, 960, 480),
        (67, 1440, 480),
        (64, 1920, 480),
        (68, 2400, 480),
        (64, 2880, 480),
        (62, 3360, 480),
        (60, 3840, 960),
        (64, 4800, 480),
        (67, 5280, 480),
        (72, 5760, 960),
        (71, 6720, 480),
        (69, 7200, 480),
        (67, 7680, 960),
        (64, 8640, 960),
        (65, 9600, 480),
        (64, 10080, 480),
        (62, 10560, 960),
        (60, 11520, 1920),
    ];
    data.iter()
        .enumerate()
        .map(|(i, &(p, onset, dur))| ScoreNote {
            event_id: format!("n{}", i + 1),
            pitch: p,
            onset_tick: onset,
            duration_tick: dur,
            source_event_ids: vec![format!("raw_{}", i + 1)],
            source_frame_range: Some((
                onset * SAMPLE_RATE * 60 / (480 * 96),
                (onset + dur) * SAMPLE_RATE * 60 / (480 * 96),
            )),
            spelling_override: None,
            confirmed_doubt: false,
            doubt_reasons: if i == 5 {
                vec![DoubtReason::PitchUnstable]
            } else {
                vec![]
            },
        })
        .collect()
}

pub(crate) fn mono_or_stereo_to_stereo(input: &[f32], ch: u16) -> Vec<f32> {
    let c = usize::from(ch.max(1));
    if c == 2 {
        return input.to_vec();
    }
    let frames = input.len() / c;
    let mut out = Vec::with_capacity(frames * 2);
    for f in 0..frames {
        let s = input[f * c];
        out.push(s);
        out.push(s);
    }
    out
}

pub(crate) fn f32_slice_to_bytes(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 4);
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

pub(crate) fn new_req() -> String {
    format!("rq_{}", Uuid::new_v4().simple())
}
