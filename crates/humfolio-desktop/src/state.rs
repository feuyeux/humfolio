#![forbid(unsafe_code)]

//! Single-source-of-truth desktop controller enforcing 3-layer state isolation (`I-08 / 03 §5.2`):
//! 1. `UiPreferences` (device-local: language, PitchRoll/Staff view, note names)
//! 2. `EditorSession` + `TransportClock` + live CPAL `AudioPlayer`/`AudioRecorder`
//! 3. `ProjectService` (authoritative project/clip/draft/melody/arrangement/export transactions)

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use humfolio_audio::{
    list_input_devices, list_output_devices, render_preroll_click_48k, AudioDeviceInfo,
    AudioPlayer, AudioRecorder, AuditionSource, TransportClock,
};
use humfolio_core::{
    resolve_locale, Arrangement, Draft, EditorSession, ErrorCode, HumfolioError, Locale, Melody,
    MessageCatalog, Meter, PlaybackMode, Project, Result, ScoreNote, ScoreView, Style,
    UiPreferences, SAMPLE_RATE,
};
use humfolio_infer::{LocalYinTranscriber, SubprocessWorkerClient, WorkerSupervisor};
use humfolio_media::{build_waveform_summary, DecodedAudio, PreparedClip, WaveformSummary};
use humfolio_project::{DataDir, ProjectService, ProjectSnapshot};
use humfolio_score::{render_pitch_roll_svg, render_staff_svg};
use humfolio_synth::{render_arrangement_offline, MixBusMode};
use serde::{Deserialize, Serialize};

use crate::workflow::mono_or_stereo_to_stereo;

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
#[expect(
    missing_debug_implementations,
    reason = "owns live CPAL streams, worker threads, and transactional state without a Debug representation"
)]
pub struct AppController {
    pub(crate) service: ProjectService,
    pub(crate) prefs: UiPreferences,
    os_locales: Vec<String>,
    pub session: EditorSession,
    pub clock: TransportClock,
    pub step: StepPage,
    pub active_project_id: Option<String>,
    pub active_decoded: Option<DecodedAudio>,
    pub active_source_path: Option<PathBuf>,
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
    pub(crate) player: Option<AudioPlayer>,
    pub(crate) recorder: Option<AudioRecorder>,
    pub(crate) worker: WorkerSupervisor,
    pub(crate) subprocess_worker: Option<SubprocessWorkerClient>,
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
            active_source_path: None,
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
            subprocess_worker: SubprocessWorkerClient::discover_sibling(),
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

    pub fn is_playing_audio(&self) -> bool {
        self.player.as_ref().is_some_and(AudioPlayer::is_playing)
    }

    pub fn playhead_sec(&self) -> f64 {
        self.player
            .as_ref()
            .map_or(0.0, |p| p.current_frame_48k() as f64 / SAMPLE_RATE as f64)
    }

    pub fn recording_level_rms(&self) -> f32 {
        self.recorder
            .as_ref()
            .map_or(0.0, AudioRecorder::live_level_rms)
    }

    pub fn recording_elapsed_sec(&self) -> f64 {
        self.recorder
            .as_ref()
            .map_or(0.0, AudioRecorder::captured_duration_sec)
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

    /// Adjust trim start or end cleanly within `[0.0, total_dur]` while keeping `>= 5.0 s`.
    pub fn nudge_trim_start(&mut self, delta_sec: f64) {
        let max_start = (self.trim_end_sec - 5.0).max(0.0);
        self.trim_start_sec = (self.trim_start_sec + delta_sec).clamp(0.0, max_start);
    }

    pub fn nudge_trim_end(&mut self, delta_sec: f64) {
        let total = self
            .active_decoded
            .as_ref()
            .map_or(120.0, |d| d.frame_count as f64 / SAMPLE_RATE as f64);
        let min_end = (self.trim_start_sec + 5.0).min(total);
        self.trim_end_sec = (self.trim_end_sec + delta_sec).clamp(min_end, total);
    }

    /// Start real microphone capture via CPAL (`01 R01` — permission requested ONLY here).
    pub fn start_recording(&mut self) -> Result<()> {
        self.stop_audio();
        if self.preroll_enabled {
            let click_mono =
                render_preroll_click_48k(self.selected_bpm, self.selected_meter.beats_per_bar());
            let mut stereo = Vec::with_capacity(click_mono.len() * 2);
            for s in click_mono {
                stereo.push(s);
                stereo.push(s);
            }
            if let Ok(p) = AudioPlayer::start_stereo_48k(Arc::new(stereo), 0, None, None) {
                self.player = Some(p);
            }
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
        self.active_source_path = None;
        Ok(dur_sec)
    }

    /// Cancel active recording without overwriting previous clip (`03 P02`).
    pub fn cancel_recording(&mut self) {
        self.stop_audio();
        self.recorder.take();
    }

    pub fn list_input_devices(&self) -> Vec<AudioDeviceInfo> {
        list_input_devices().unwrap_or_default()
    }

    pub fn list_output_devices(&self) -> Vec<AudioDeviceInfo> {
        list_output_devices().unwrap_or_default()
    }

    pub fn current_snapshot(&self) -> Result<ProjectSnapshot> {
        let pid = self
            .active_project_id
            .as_deref()
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "no active project"))?;
        self.service.get_live_snapshot(pid)
    }

    /// Toggle play/stop for the `Space` shortcut based on the current workflow step.
    pub fn toggle_play_pause(&mut self) -> Result<()> {
        if self.is_playing_audio() || self.session.playing {
            self.stop_audio();
            return Ok(());
        }
        let source = match self.step {
            StepPage::Record => AuditionSource::VocalRaw,
            StepPage::Edit => AuditionSource::PianoGuide,
            StepPage::Arrange | StepPage::Export => AuditionSource::BackingOnly,
        };
        self.play_audible_preview(source)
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
            AuditionSource::PianoGuide
            | AuditionSource::BackingOnly
            | AuditionSource::VocalWithBacking => {
                let snap = self.current_snapshot()?;
                let mel = if let Some(mid) = snap.project.active_melody_id.as_deref() {
                    snap.melodies.iter().find(|m| m.melody_id() == mid).cloned()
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
                    vocal.map_or(1, |v| v.1),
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
            .ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "selected note missing")
            })?;

        let end_tick = draft
            .notes
            .last()
            .map_or(1920, |n| n.onset_tick + n.duration_tick);
        self.clock
            .start_ab_compare(target_id, note.onset_tick, note.duration_tick, end_tick);
        self.session.ab_comparing = true;
        self.session.playing = false;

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
            .map_or(1, |p| p.source_clip.channels);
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
        let saved_project_count = self.service.list_saved_projects().map_or(0, |v| v.len());
        let snap = self.current_snapshot().ok();
        let current_rev = snap.as_ref().map_or(0, |s| s.project.rev);
        let note_count = snap
            .as_ref()
            .and_then(|s| s.drafts.last())
            .map_or(0, |d| d.notes.len());
        let arrangement_count = snap.as_ref().map_or(0, |s| s.arrangements.len());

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
}
