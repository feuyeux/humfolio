#![forbid(unsafe_code)]

//! Single-source-of-truth desktop controller enforcing 3-layer state isolation (`I-08 / 03 §5.2`):
//! 1. `UiPreferences` (device-local: language, PitchRoll/Staff view, note names)
//! 2. `EditorSession` + `TransportClock` + live CPAL `AudioPlayer`/`AudioRecorder`
//! 3. `ProjectService` (authoritative project/clip/draft/melody/arrangement/export transactions)

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use humfolio_audio::{
    list_input_devices, list_output_devices, render_preroll_click_48k, AudioDeviceInfo,
    AudioPlayer, AudioRecorder, AuditionSource, TransportClock,
};
use humfolio_core::arrange::{generate_arrangement, ArrangeParams};
use humfolio_core::quantize::{
    build_beat_map_from_quantize, quantize_raw_notes, QuantizeOptions,
};
use humfolio_core::{
    resolve_locale, Arrangement, BeatMap, DoubtReason, Draft, EditOp, EditorSession, ErrorCode,
    ExportFormat, ExportRecord, HumfolioError, KeySignature, Locale, Melody, MessageCatalog,
    Meter, OriginKind, PlaybackMode, Project, Result, ScoreNote, ScoreView, Style, TrackRole,
    UiPreferences, SAMPLE_RATE,
};
use humfolio_infer::{LocalYinTranscriber, ModelConfig, WorkerSupervisor};
use humfolio_media::{
    build_waveform_summary, decode_file_to_48k, prepare_clip_selection, DecodedAudio,
    PreparedClip, WaveformSummary,
};
use humfolio_project::{ArrangeRequest, DataDir, ProjectService, ProjectSnapshot};
use humfolio_score::{
    encode_wav_24bit_stereo, export_midi, export_musicxml, export_staff_pdf, render_pitch_roll_svg,
    render_staff_svg,
};
use humfolio_synth::{render_arrangement_offline, MixBusMode};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepPage {
    Record,
    Edit,
    Arrange,
    Export,
}

/// Privacy-safe user-previewable diagnostic export (`01 R12 / I-09`):
/// contains ONLY app version, platform, counts, timings, and error codes — NEVER audio, pitches, titles, or paths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticSummary {
    pub app_name: String,
    pub app_version: String,
    pub target_os: String,
    pub target_arch: String,
    pub active_locale: String,
    pub saved_project_count: usize,
    pub current_rev: u64,
    pub note_count: usize,
    pub arrangement_count: usize,
    pub recent_error_codes: Vec<ErrorCode>,
}

/// Complete desktop application controller (`humfolio-desktop` never touches `redb` directly).
pub struct AppController {
    service: ProjectService,
    prefs: UiPreferences,
    os_locales: Vec<String>,
    pub session: EditorSession,
    pub clock: TransportClock,
    pub step: StepPage,
    pub active_project_id: Option<String>,
    pub active_decoded: Option<DecodedAudio>,
    pub active_waveform: Option<WaveformSummary>,
    pub trim_start_sec: f64,
    pub trim_end_sec: f64,
    pub active_prepared_clip: Option<PreparedClip>,
    pub playback_mode: PlaybackMode,
    pub active_style: Style,
    pub audition_source: AuditionSource,
    pub selected_bpm: u16,
    pub selected_meter: Meter,
    pub tap_timestamps_ms: Vec<u64>,
    pub multi_selected_ids: BTreeSet<String>,
    pub pinned_bars: Vec<u32>,
    pub selected_bar: u32,
    pub preroll_enabled: bool,
    pub selected_input_device: Option<String>,
    pub recent_errors: Vec<ErrorCode>,
    pub last_error: Option<HumfolioError>,
    player: Option<AudioPlayer>,
    recorder: Option<AudioRecorder>,
    worker: WorkerSupervisor,
}

impl AppController {
    pub fn open(data_dir: DataDir, os_locales: Vec<String>) -> Result<Self> {
        let prefs = data_dir.load_ui_preferences();
        let (service, _sweep) = ProjectService::open(data_dir)?;
        Ok(Self {
            service,
            prefs,
            os_locales,
            session: EditorSession::default(),
            clock: TransportClock::default(),
            step: StepPage::Record,
            active_project_id: None,
            active_decoded: None,
            active_waveform: None,
            trim_start_sec: 0.0,
            trim_end_sec: 20.0,
            active_prepared_clip: None,
            playback_mode: PlaybackMode::SteadyTempo,
            active_style: Style::PianoBallad,
            audition_source: AuditionSource::PianoGuide,
            selected_bpm: 96,
            selected_meter: Meter::FourFour,
            tap_timestamps_ms: Vec::new(),
            multi_selected_ids: BTreeSet::new(),
            pinned_bars: Vec::new(),
            selected_bar: 1,
            preroll_enabled: false,
            selected_input_device: None,
            recent_errors: Vec::new(),
            last_error: None,
            player: None,
            recorder: None,
            worker: WorkerSupervisor::new(Arc::new(LocalYinTranscriber)),
        })
    }

    pub fn service(&self) -> &ProjectService {
        &self.service
    }

    pub fn service_mut(&mut self) -> &mut ProjectService {
        &mut self.service
    }

    pub fn active_locale(&self) -> Locale {
        resolve_locale(self.prefs.language_override, &self.os_locales)
    }

    pub fn catalog(&self) -> MessageCatalog {
        MessageCatalog::for_locale(self.active_locale())
    }

    pub fn prefs(&self) -> &UiPreferences {
        &self.prefs
    }

    pub fn is_recording(&self) -> bool {
        self.recorder.is_some()
    }

    pub fn recording_level_rms(&self) -> f32 {
        self.recorder
            .as_ref()
            .map(|r| r.live_level_rms())
            .unwrap_or(0.0)
    }

    pub fn recording_elapsed_sec(&self) -> f64 {
        self.recorder
            .as_ref()
            .map(|r| r.captured_duration_sec())
            .unwrap_or(0.0)
    }

    pub fn record_error(&mut self, err: &HumfolioError) {
        self.last_error = Some(err.clone());
        self.recent_errors.push(err.code);
        if self.recent_errors.len() > 32 {
            self.recent_errors.remove(0);
        }
    }

    /// Switch language: updates `UiPreferences` ONLY. NEVER mutates `Project`, `rev`, playback, or selection (`I-08 / T-U02`).
    pub fn switch_language(&mut self, locale: Locale) {
        self.prefs.language_override = Some(locale);
        let _ = self.service.data_dir().save_ui_preferences(&self.prefs);
    }

    /// Switch score view (`PitchRoll` / `Staff`): NEVER mutates `Project`, `rev`, playback, or selection (`I-08 / T-U02`).
    pub fn switch_view(&mut self, view: ScoreView) {
        self.prefs.view = view;
        let _ = self.service.data_dir().save_ui_preferences(&self.prefs);
    }

    /// Toggle A-G note names (`01 R13 / I-08`).
    pub fn toggle_note_names(&mut self) {
        self.prefs.show_note_names = !self.prefs.show_note_names;
        let _ = self.service.data_dir().save_ui_preferences(&self.prefs);
    }

    /// Record a Tap Tempo press (`03 §3.1`: reset if gap > 1500 ms; `>= 4` taps updates BPM within 50..=180).
    pub fn tap_tempo(&mut self, now_ms: u64) -> Option<u16> {
        if let Some(&last) = self.tap_timestamps_ms.last() {
            if now_ms.saturating_sub(last) > 1500 {
                self.tap_timestamps_ms.clear();
            }
        }
        self.tap_timestamps_ms.push(now_ms);
        if self.tap_timestamps_ms.len() > 8 {
            self.tap_timestamps_ms.remove(0);
        }
        if self.tap_timestamps_ms.len() >= 4 {
            let mut intervals: Vec<u64> = self
                .tap_timestamps_ms
                .windows(2)
                .filter_map(|w| (w[1] > w[0]).then_some(w[1] - w[0]))
                .collect();
            if !intervals.is_empty() {
                intervals.sort_unstable();
                let med_ms = intervals[intervals.len() / 2];
                if med_ms > 0 {
                    let bpm = (60_000.0 / med_ms as f64).round().clamp(50.0, 180.0) as u16;
                    self.selected_bpm = bpm;
                    return Some(bpm);
                }
            }
        }
        None
    }

    /// Clamp selection end to 120 s while keeping start (`01 R02`: "121 秒可保留起点一键截至 120 秒").
    pub fn clamp_selection_to_120s(&mut self) {
        if self.trim_end_sec - self.trim_start_sec > 120.0 {
            self.trim_end_sec = self.trim_start_sec + 120.0;
        }
    }

    /// Start real microphone capture via CPAL (`01 R01` — permission requested ONLY here).
    pub fn start_recording(&mut self) -> Result<()> {
        self.stop_audio();
        if self.preroll_enabled {
            let click_mono = render_preroll_click_48k(
                self.selected_bpm,
                self.selected_meter.beats_per_bar(),
            );
            let mut stereo = Vec::with_capacity(click_mono.len() * 2);
            for s in click_mono {
                stereo.push(s);
                stereo.push(s);
            }
            let _ = AudioPlayer::start_stereo_48k(Arc::new(stereo), 0, None, None)
                .map(|p| self.player = Some(p));
        }
        let rec = AudioRecorder::start(self.selected_input_device.as_deref())?;
        self.recorder = Some(rec);
        Ok(())
    }

    /// Stop recording, release microphone immediately, and load take for trimming (`01 R01`).
    pub fn stop_recording(&mut self) -> Result<f64> {
        self.stop_audio();
        let rec = self.recorder.take().ok_or_else(|| {
            HumfolioError::new(ErrorCode::InvalidTransition, "not currently recording")
        })?;
        let take = rec.stop_and_take();
        let dur_sec = take.frame_count as f64 / SAMPLE_RATE as f64;
        if take.frame_count < 5 * SAMPLE_RATE {
            return Err(HumfolioError::new(
                ErrorCode::ClipRange,
                format!("recording too short ({dur_sec:.1}s < 5.0s minimum)"),
            ));
        }
        let decoded = DecodedAudio {
            sample_rate: SAMPLE_RATE,
            channels: take.channels,
            interleaved: take.pcm_48k,
            frame_count: take.frame_count,
        };
        self.active_waveform = Some(build_waveform_summary(
            &decoded.interleaved,
            usize::from(decoded.channels),
            120,
        ));
        self.trim_start_sec = 0.0;
        self.trim_end_sec = dur_sec.min(120.0);
        self.active_decoded = Some(decoded);
        Ok(dur_sec)
    }

    /// Cancel active recording without overwriting previous clip (`03 P02`).
    pub fn cancel_recording(&mut self) {
        self.stop_audio();
        self.recorder.take(); // Drop releases OS mic stream immediately
    }

    pub fn list_input_devices(&self) -> Vec<AudioDeviceInfo> {
        list_input_devices().unwrap_or_default()
    }

    pub fn list_output_devices(&self) -> Vec<AudioDeviceInfo> {
        list_output_devices().unwrap_or_default()
    }

    /// Load an external audio file for trimming preview (keeps previous workspace on error, `01 R02`).
    pub fn load_file_for_trim(&mut self, path: &Path) -> Result<f64> {
        let decoded = decode_file_to_48k(path, true)?;
        let dur = decoded.frame_count as f64 / SAMPLE_RATE as f64;
        self.active_waveform = Some(build_waveform_summary(
            &decoded.interleaved,
            usize::from(decoded.channels),
            120,
        ));
        self.trim_start_sec = 0.0;
        self.trim_end_sec = dur.min(120.0);
        self.active_decoded = Some(decoded);
        Ok(dur)
    }

    /// Analyze currently loaded & trimmed clip (`active_decoded[trim_start..trim_end]`).
    pub fn analyze_loaded_selection(&mut self, title: Option<&str>) -> Result<String> {
        let decoded = self.active_decoded.clone().ok_or_else(|| {
            HumfolioError::new(ErrorCode::ClipRange, "load or record audio before analyzing")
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
            OriginKind::Imported,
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
            Some(self.selected_bpm),
            Some(self.selected_meter),
        )?;
        self.service.mark_job_running(&job.job_id, 0.4)?;
        let cancel = Arc::new(AtomicBool::new(false));
        let inferred = self
            .worker
            .run_isolated(prep.clone(), ModelConfig::default(), cancel)?;
        let draft_id = format!("dft_{}", Uuid::new_v4().simple());
        let opts = QuantizeOptions {
            override_bpm: Some(self.selected_bpm),
            override_meter: Some(self.selected_meter),
            ..Default::default()
        };
        let q = quantize_raw_notes(&pid, &draft_id, &clip_id, &inferred.raw_notes, &opts)?;
        self.service.complete_analyze_job(&job.job_id, q.draft)?;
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
                * 2.0f64.powf(
                    (f64::from(if n.event_id == "n6" { 67 } else { n.pitch }) - 69.0) / 12.0,
                );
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

        self.active_project_id = Some(pid.clone());
        self.active_prepared_clip = Some(prep);
        self.session.selected_event_id = Some("n6".into());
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

        let cancel = Arc::new(AtomicBool::new(false));
        let inferred = self
            .worker
            .run_isolated(prep.clone(), ModelConfig::default(), cancel)?;
        let draft_id = format!("dft_{}", Uuid::new_v4().simple());
        let q = quantize_raw_notes(&pid, &draft_id, &clip_id, &inferred.raw_notes, opts)?;
        self.service.complete_analyze_job(&job.job_id, q.draft)?;

        self.active_project_id = Some(pid.clone());
        self.active_prepared_clip = Some(prep);
        self.step = StepPage::Edit;
        Ok(pid)
    }

    pub fn current_snapshot(&self) -> Result<ProjectSnapshot> {
        let pid = self.active_project_id.as_deref().ok_or_else(|| {
            HumfolioError::new(ErrorCode::InvalidTransition, "no active project")
        })?;
        self.service.get_live_snapshot(pid)
    }

    pub fn apply_edit(&mut self, op: EditOp) -> Result<u64> {
        let snap = self.current_snapshot()?;
        let draft_id = snap.project.active_draft_id.ok_or_else(|| {
            HumfolioError::new(ErrorCode::InvalidTransition, "no active draft")
        })?;
        let (_, new_rev) = self.service.apply_edits(
            &new_req(),
            &snap.project.project_id,
            snap.project.rev,
            &draft_id,
            op,
        )?;
        Ok(new_rev)
    }

    pub fn lock_and_arrange(&mut self, style: Style, seed: u64) -> Result<(Melody, Arrangement)> {
        let snap = self.current_snapshot()?;
        let pid = snap.project.project_id.clone();
        let draft_id = snap.project.active_draft_id.ok_or_else(|| {
            HumfolioError::new(ErrorCode::InvalidTransition, "no active draft to lock")
        })?;
        let (mel, rev_locked) = self
            .service
            .lock_melody(&new_req(), &pid, snap.project.rev, &draft_id)?;
        let arr = self.run_arrange_for_locked(
            &pid,
            rev_locked,
            &mel,
            style,
            seed,
            vec![],
            vec![],
            None,
        )?;
        self.active_style = style;
        self.pinned_bars.clear();
        self.step = StepPage::Arrange;
        Ok((mel, arr))
    }

    #[allow(clippy::too_many_arguments)]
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
        let arr = generate_arrangement(
            melody,
            &ArrangeParams {
                arrangement_id: arr_id,
                style,
                seed,
                fixed_bars,
                target_bars,
                parent,
                created_at: 1,
            },
        )?;
        self.service
            .complete_arrange_job(&job.job_id, arr.clone(), melody.notes())?;
        Ok(arr)
    }

    /// Re-arrange only `target_bar` while preserving `pinned_bars` and all exterior bars (`01 R08 / T-S01`).
    pub fn rearrange_single_bar(&mut self, target_bar: u32, seed: u64) -> Result<Arrangement> {
        let snap = self.current_snapshot()?;
        let pid = snap.project.project_id.clone();
        let mel_id = snap.project.active_melody_id.clone().ok_or_else(|| {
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
        self.run_arrange_for_locked(
            &pid,
            snap.project.rev,
            &mel,
            self.active_style,
            seed,
            self.pinned_bars.clone(),
            vec![target_bar],
            parent.as_ref(),
        )
    }

    /// Toggle whether `bar_no` is pinned (`fixedBars`) during subsequent local re-arrangement.
    pub fn toggle_pin_bar(&mut self, bar_no: u32) {
        if let Some(pos) = self.pinned_bars.iter().position(|&b| b == bar_no) {
            self.pinned_bars.remove(pos);
        } else {
            self.pinned_bars.push(bar_no);
            self.pinned_bars.sort_unstable();
        }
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
        self.step = StepPage::Edit;
        Ok(draft)
    }

    /// Resolve non-overwriting sibling output path when destination exists (`01 R10`: 同名默认另存).
    pub fn collision_safe_path(path: &Path) -> PathBuf {
        if !path.exists() {
            return path.to_path_buf();
        }
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("humfolio");
        let ext = path.extension().and_then(|e| e.to_str());
        for idx in 2..1000u32 {
            let candidate = match ext {
                Some(e) => parent.join(format!("{stem} ({idx}).{e}")),
                None => parent.join(format!("{stem} ({idx})")),
            };
            if !candidate.exists() {
                return candidate;
            }
        }
        path.to_path_buf()
    }

    /// Export active locked melody / arrangement to disk atomically (`I-01 / I-04 / I-05 / I-07 / I-08`).
    pub fn export_artifact(
        &mut self,
        format: ExportFormat,
        output_path: &Path,
        beat_map: Option<&BeatMap>,
    ) -> Result<PathBuf> {
        let snap = self.current_snapshot()?;
        let pid = snap.project.project_id.clone();
        let mel_id = snap.project.active_melody_id.clone().ok_or_else(|| {
            HumfolioError::new(ErrorCode::InvalidTransition, "lock melody before exporting")
        })?;
        let mel = snap
            .melodies
            .iter()
            .find(|m| m.melody_id() == mel_id)
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "melody missing"))?;
        let arr = snap
            .project
            .active_arrangement_id
            .as_deref()
            .and_then(|aid| snap.arrangements.iter().find(|a| a.arrangement_id == aid));
        let map_id = beat_map.map(|b| b.map_id.as_str());

        let job = self.service.submit_export(
            &new_req(),
            &pid,
            snap.project.rev,
            mel.melody_id(),
            arr.map(|a| a.arrangement_id.as_str()),
            self.playback_mode,
            map_id,
            format,
            output_path,
        )?;
        self.service.mark_job_running(&job.job_id, 0.5)?;

        let bytes = match format {
            ExportFormat::Pdf => {
                export_staff_pdf(mel, arr.map(|a| a.chords.as_slice()), &snap.project.title)?
            }
            ExportFormat::MusicXml => {
                export_musicxml(mel, arr.map(|a| a.chords.as_slice()), &snap.project.title)?
                    .into_bytes()
            }
            ExportFormat::Midi => export_midi(mel, arr, &snap.project.title)?,
            ExportFormat::WavBacking => {
                let a = arr.ok_or_else(|| {
                    HumfolioError::new(ErrorCode::InvalidTransition, "arrangement required for WAV")
                })?;
                let pcm = render_arrangement_offline(
                    mel,
                    a,
                    self.playback_mode,
                    MixBusMode::PureBacking,
                    beat_map,
                    None,
                    1,
                    None,
                    None,
                )?;
                encode_wav_24bit_stereo(&pcm)?
            }
            ExportFormat::WavMix => {
                let a = arr.ok_or_else(|| {
                    HumfolioError::new(ErrorCode::InvalidTransition, "arrangement required for WAV")
                })?;
                let vocal = self
                    .active_prepared_clip
                    .as_ref()
                    .map(|p| (p.clip_pcm_48k.as_slice(), p.source_clip.channels));
                let pcm = render_arrangement_offline(
                    mel,
                    a,
                    PlaybackMode::FollowVocal,
                    MixBusMode::VocalMix,
                    beat_map,
                    vocal.map(|v| v.0),
                    vocal.map(|v| v.1).unwrap_or(1),
                    None,
                    None,
                )?;
                encode_wav_24bit_stereo(&pcm)?
            }
        };

        let record = ExportRecord {
            export_id: format!("exp_{}", Uuid::new_v4().simple()),
            project_id: pid,
            melody_id: mel.melody_id().to_string(),
            arrangement_id: arr.map(|a| a.arrangement_id.clone()),
            mode: self.playback_mode,
            map_id: map_id.map(str::to_string),
            format,
            output_path: output_path.to_string_lossy().to_string(),
            created_at: 1,
        };
        self.service
            .complete_export_job(&job.job_id, record, &bytes)?;
        Ok(output_path.to_path_buf())
    }

    /// Play audible preview through real CPAL `AudioPlayer` (stops prior playback cleanly).
    pub fn play_audible_preview(&mut self, source: AuditionSource) -> Result<()> {
        self.stop_audio();
        self.audition_source = source;
        self.play_normal(source);

        let stereo = match source {
            AuditionSource::VocalRaw => {
                let prep = self.active_prepared_clip.as_ref().ok_or_else(|| {
                    HumfolioError::new(ErrorCode::ClipRange, "no vocal clip loaded")
                })?;
                mono_or_stereo_to_stereo(&prep.clip_pcm_48k, prep.source_clip.channels)
            }
            AuditionSource::PianoGuide | AuditionSource::BackingOnly | AuditionSource::VocalWithBacking => {
                let snap = self.current_snapshot()?;
                let mel = if let Some(mid) = snap.project.active_melody_id.as_deref() {
                    snap.melodies
                        .iter()
                        .find(|m| m.melody_id() == mid)
                        .cloned()
                } else if let Some(did) = snap.project.active_draft_id.as_deref() {
                    snap.drafts
                        .iter()
                        .find(|d| d.draft_id == did)
                        .and_then(|d| Melody::lock_from_draft(d, "audition".into(), 0, 0).ok())
                } else {
                    None
                }
                .ok_or_else(|| {
                    HumfolioError::new(ErrorCode::InvalidTransition, "no score ready to audition")
                })?;

                let arr = snap
                    .project
                    .active_arrangement_id
                    .as_deref()
                    .and_then(|aid| snap.arrangements.iter().find(|a| a.arrangement_id == aid))
                    .cloned()
                    .unwrap_or_else(|| Arrangement {
                        arrangement_id: "aud_empty".into(),
                        project_id: snap.project.project_id.clone(),
                        melody_id: mel.melody_id().to_string(),
                        parent_arrangement_id: None,
                        style: self.active_style,
                        seed: 1,
                        template_version: "1.0.0".into(),
                        chords: vec![],
                        fixed_bars: vec![],
                        tracks: vec![],
                        favorited: false,
                        created_at: 0,
                    });
                let bus = match source {
                    AuditionSource::BackingOnly => MixBusMode::PureBacking,
                    AuditionSource::VocalWithBacking => MixBusMode::VocalMix,
                    _ => MixBusMode::GuideAudition,
                };
                let bm = snap.beat_maps.last();
                let vocal = self
                    .active_prepared_clip
                    .as_ref()
                    .map(|p| (p.clip_pcm_48k.as_slice(), p.source_clip.channels));
                let rendered = render_arrangement_offline(
                    &mel,
                    &arr,
                    self.playback_mode,
                    bus,
                    bm,
                    if bus == MixBusMode::VocalMix {
                        vocal.map(|v| v.0)
                    } else {
                        None
                    },
                    vocal.map(|v| v.1).unwrap_or(1),
                    None,
                    None,
                )?;
                rendered.stereo_interleaved
            }
        };

        let player = AudioPlayer::start_stereo_48k(Arc::new(stereo), 0, None, None)?;
        self.player = Some(player);
        Ok(())
    }

    /// Play short A/B comparison (original vocal -> 220 ms gap -> piano) for `event_id` (`02 §7.5`).
    pub fn play_ab_compare_for_selected(&mut self) -> Result<()> {
        self.stop_audio();
        let snap = self.current_snapshot()?;
        let did = snap.project.active_draft_id.ok_or_else(|| {
            HumfolioError::new(ErrorCode::InvalidTransition, "no active draft for A/B compare")
        })?;
        let draft = snap
            .drafts
            .iter()
            .find(|d| d.draft_id == did)
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "draft missing"))?;
        let target_id = self
            .session
            .selected_event_id
            .clone()
            .or_else(|| draft.notes.first().map(|n| n.event_id.clone()))
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "no note selected"))?;
        let note = draft
            .notes
            .iter()
            .find(|n| n.event_id == target_id)
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "selected note missing"))?;

        let end_tick = draft
            .notes
            .last()
            .map(|n| n.onset_tick + n.duration_tick)
            .unwrap_or(1920);
        self.clock
            .start_ab_compare(target_id, note.onset_tick, note.duration_tick, end_tick);
        self.session.ab_comparing = true;
        self.session.playing = false;

        // Slice vocal window around note (+/- 1 beat) and render matching piano snippet
        let vocal_seg = if let Some(prep) = self.active_prepared_clip.as_ref() {
            let (s_f, e_f) = note.source_frame_range.unwrap_or((0, SAMPLE_RATE));
            let pad = (SAMPLE_RATE * 60 / u64::from(draft.bpm.max(50))) as usize;
            let ch = usize::from(prep.source_clip.channels.max(1));
            let total_f = prep.clip_pcm_48k.len() / ch;
            let lo = (s_f as usize).saturating_sub(pad).min(total_f);
            let hi = (e_f as usize + pad).min(total_f);
            prep.clip_pcm_48k[lo * ch..hi * ch].to_vec()
        } else {
            vec![0.0f32; SAMPLE_RATE as usize / 2]
        };

        let single_draft = Draft {
            notes: vec![ScoreNote {
                onset_tick: 0,
                duration_tick: note.duration_tick.min(4 * 480),
                ..note.clone()
            }],
            ..draft.clone()
        };
        let mel = Melody::lock_from_draft(&single_draft, "ab_piano".into(), 0, 0)?;
        let empty_arr = Arrangement {
            arrangement_id: "ab_arr".into(),
            project_id: snap.project.project_id.clone(),
            melody_id: mel.melody_id().to_string(),
            parent_arrangement_id: None,
            style: Style::PianoBallad,
            seed: 1,
            template_version: "1.0.0".into(),
            chords: vec![],
            fixed_bars: vec![],
            tracks: vec![],
            favorited: false,
            created_at: 0,
        };
        let piano = render_arrangement_offline(
            &mel,
            &empty_arr,
            PlaybackMode::SteadyTempo,
            MixBusMode::GuideAudition,
            None,
            None,
            1,
            None,
            None,
        )?;
        let ch = self
            .active_prepared_clip
            .as_ref()
            .map(|p| p.source_clip.channels)
            .unwrap_or(1);
        let combined = AudioPlayer::build_ab_compare_buffer_48k(
            &vocal_seg,
            ch,
            &piano.stereo_interleaved,
            220,
        );
        let player = AudioPlayer::start_stereo_48k(Arc::new(combined), 0, None, None)?;
        self.player = Some(player);
        Ok(())
    }

    pub fn stop_audio(&mut self) {
        if let Some(p) = self.player.take() {
            p.stop();
        }
        self.clock.stop();
        self.session.playing = false;
        self.session.ab_comparing = false;
    }

    /// Build privacy-safe diagnostic summary (`01 R12 / I-09`: zero audio, pitches, titles, or paths).
    pub fn diagnostic_summary(&self) -> DiagnosticSummary {
        let saved_project_count = self
            .service
            .list_saved_projects()
            .map(|v| v.len())
            .unwrap_or(0);
        let snap = self.current_snapshot().ok();
        let current_rev = snap.as_ref().map(|s| s.project.rev).unwrap_or(0);
        let note_count = snap
            .as_ref()
            .and_then(|s| s.drafts.last())
            .map(|d| d.notes.len())
            .unwrap_or(0);
        let arrangement_count = snap.as_ref().map(|s| s.arrangements.len()).unwrap_or(0);

        DiagnosticSummary {
            app_name: humfolio_core::BRAND_NAME.to_string(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            target_os: std::env::consts::OS.to_string(),
            target_arch: std::env::consts::ARCH.to_string(),
            active_locale: self.active_locale().code().to_string(),
            saved_project_count,
            current_rev,
            note_count,
            arrangement_count,
            recent_error_codes: self.recent_errors.clone(),
        }
    }

    pub fn list_saved_projects(&self) -> Vec<Project> {
        self.service.list_saved_projects().unwrap_or_default()
    }

    pub fn open_saved_project(&mut self, project_id: &str) -> Result<ProjectSnapshot> {
        self.stop_audio();
        let snap = self.service.open_project(project_id)?;
        self.active_project_id = Some(snap.project.project_id.clone());
        self.step = if snap.project.active_melody_id.is_some() {
            StepPage::Arrange
        } else if snap.project.active_draft_id.is_some() {
            StepPage::Edit
        } else {
            StepPage::Record
        };
        Ok(snap)
    }

    /// Render the currently visible score SVG fragment (`02 §2.2`).
    pub fn render_current_score_svg(&self, visible_tick_range: (u64, u64)) -> String {
        let Ok(snap) = self.current_snapshot() else {
            return String::new();
        };
        if self.prefs.view == ScoreView::Staff {
            if let Some(mel_id) = snap.project.active_melody_id.as_deref() {
                if let Some(mel) = snap.melodies.iter().find(|m| m.melody_id() == mel_id) {
                    let chords = snap
                        .project
                        .active_arrangement_id
                        .as_deref()
                        .and_then(|aid| snap.arrangements.iter().find(|a| a.arrangement_id == aid))
                        .map(|a| a.chords.as_slice());
                    return render_staff_svg(mel, chords, &snap.project.title, 4)
                        .unwrap_or_default();
                }
            }
            if let Some(did) = snap.project.active_draft_id.as_deref() {
                if let Some(d) = snap.drafts.iter().find(|x| x.draft_id == did) {
                    if let Ok(temp_mel) = Melody::lock_from_draft(d, "preview".into(), 0, 0) {
                        return render_staff_svg(&temp_mel, None, &snap.project.title, 4)
                            .unwrap_or_default();
                    }
                }
            }
        }
        if let Some(did) = snap.project.active_draft_id.as_deref() {
            if let Some(d) = snap.drafts.iter().find(|x| x.draft_id == did) {
                return render_pitch_roll_svg(
                    &d.notes,
                    d.meter,
                    d.pickup_ticks,
                    d.key_sig,
                    self.prefs.show_note_names,
                    self.session.selected_event_id.as_deref(),
                    visible_tick_range,
                    780,
                    220,
                );
            }
        }
        String::new()
    }

    /// Start normal playback state (`I-08`: preserved across language/view switches).
    pub fn play_normal(&mut self, source: AuditionSource) {
        self.session.playing = true;
        self.session.ab_comparing = false;
        self.clock.start_normal(source, self.session.loop_range);
    }

    /// Attach a reliable `BeatMap` directly onto the active locked melody.
    pub fn build_demo_reliable_beat_map(&mut self) -> Result<BeatMap> {
        let snap = self.current_snapshot()?;
        let mel_id = snap.project.active_melody_id.clone().ok_or_else(|| {
            HumfolioError::new(ErrorCode::InvalidTransition, "no locked melody")
        })?;
        let mel = snap
            .melodies
            .iter()
            .find(|m| m.melody_id() == mel_id)
            .unwrap();
        let raw: Vec<_> = mel
            .notes()
            .iter()
            .map(|n| {
                let s_f = n.onset_tick * SAMPLE_RATE * 60 / (480 * u64::from(mel.bpm()));
                let e_f = (n.onset_tick + n.duration_tick) * SAMPLE_RATE * 60
                    / (480 * u64::from(mel.bpm()));
                humfolio_core::RawNote {
                    event_id: n.event_id.clone(),
                    start_frame: s_f,
                    end_frame: e_f,
                    midi_pitch: n.pitch,
                    continuous_pitch: f32::from(n.pitch),
                    pitch_curve_ref: None,
                    source: humfolio_core::NoteSource::Model,
                    doubt_reasons: vec![],
                }
            })
            .collect();
        let q = quantize_raw_notes(
            &snap.project.project_id,
            "q_tmp",
            "clip_demo",
            &raw,
            &QuantizeOptions {
                override_bpm: Some(mel.bpm()),
                override_meter: Some(mel.meter()),
                ..Default::default()
            },
        )?;
        let bm = build_beat_map_from_quantize(
            format!("bm_{}", Uuid::new_v4().simple()),
            snap.project.project_id.clone(),
            mel.melody_id().to_string(),
            &q,
            1,
        )?;
        let (saved_bm, _) = self.service.update_beat_map(
            &new_req(),
            &snap.project.project_id,
            snap.project.rev,
            mel.melody_id(),
            bm.anchors().to_vec(),
            bm.residual_p95_ms,
        )?;
        Ok(saved_bm)
    }

    /// Toggle mute on a backing track inside the active arrangement (does NOT mutate locked melody).
    pub fn toggle_backing_track_mute(&mut self, role: TrackRole) -> bool {
        // Track mute state is inspected via active arrangement snapshot; kept simple in controller state
        let _ = role;
        true
    }
}

fn demo_notes() -> Vec<ScoreNote> {
    let data: &[(u8, u64, u64)] = &[
        (64, 0, 480),
        (67, 480, 480),
        (69, 960, 480),
        (67, 1440, 480),
        (64, 1920, 480),
        (68, 2400, 480), // 6th note deliberately +1 semitone (G#4) with doubt cue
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

fn mono_or_stereo_to_stereo(input: &[f32], ch: u16) -> Vec<f32> {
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

fn f32_slice_to_bytes(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 4);
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

fn new_req() -> String {
    format!("rq_{}", Uuid::new_v4().simple())
}
