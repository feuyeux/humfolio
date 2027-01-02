#![forbid(unsafe_code)]

//! Single-source-of-truth desktop controller enforcing 3-layer state isolation (`I-08 / 03 §5.2`):
//! 1. `UiPreferences` (device-local: language, PitchRoll/Staff view, note names)
//! 2. `EditorSession` + `TransportClock` + live CPAL `AudioPlayer`/`AudioRecorder`
//! 3. `ProjectService` (authoritative project/clip/draft/melody/arrangement/export transactions)

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use humfolio_audio::{
    list_input_devices, AudioDeviceInfo, AudioPlayer, AudioRecorder, AuditionSource, RecordedTake,
    TransportClock,
};
use humfolio_core::{
    resolve_locale, ArrangeDensity, BackingTrackSpec, EditorSession, ErrorCode, HarmonyFlavor,
    HumfolioError, LeadTimbre, Locale, Melody, MessageCatalog, Meter, PlaybackMode, Project,
    Result, ScoreView, Style, UiPreferences, SAMPLE_RATE,
};
use humfolio_infer::{SubprocessWorkerClient, TranscriptionSensitivity};
use humfolio_media::{build_waveform_summary, DecodedAudio, PreparedClip, WaveformSummary};
use humfolio_project::{DataDir, ProjectService, ProjectSnapshot};
use humfolio_score::{render_pitch_roll_selection, render_staff_svg};
use humfolio_synth::Sf2Bank;
use serde::{Deserialize, Serialize};

use crate::async_job::BackgroundJobManager;
mod recording;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepPage {
    Record,
    Edit,
    Arrange,
    Export,
}

/// Persistent recording outcome shown directly inside the Record card so the user always sees
/// whether audio was actually captured, how long it is, and why a take failed or was silent.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum RecordingFeedback {
    #[default]
    Idle,
    Recording,
    CapturedReady {
        dur_sec: f64,
        peak_rms: f32,
        device_name: String,
    },
    CapturedTooShort {
        dur_sec: f64,
        peak_rms: f32,
        device_name: String,
    },
    CapturedSilent {
        dur_sec: f64,
        device_name: String,
    },
    CaptureEmpty {
        device_name: String,
        stream_error: Option<String>,
    },
    Cancelled,
    Failed(String),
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
    preferences_unsaved: bool,
    os_locales: Vec<String>,
    pub session: EditorSession,
    pub clock: TransportClock,
    pub step: StepPage,
    pub active_project_id: Option<String>,
    pub active_decoded: Option<Arc<DecodedAudio>>,
    pub active_source_path: Option<PathBuf>,
    pub active_waveform: Option<WaveformSummary>,
    pub trim_start_sec: f64,
    pub trim_end_sec: f64,
    pub active_prepared_clip: Option<Arc<PreparedClip>>,
    pub playback_mode: PlaybackMode,
    pub active_style: Style,
    pub arrange_density: ArrangeDensity,
    pub harmony_flavor: HarmonyFlavor,
    pub custom_instrumentation: Option<Vec<BackingTrackSpec>>,
    pub variation_counter: u32,
    pub lead_timbre: LeadTimbre,
    pub transcription_sensitivity: TranscriptionSensitivity,
    pub(crate) active_sf2: Option<Arc<Sf2Bank>>,
    pub active_sf2_label: String,
    pub audition_source: AuditionSource,
    pub selected_bpm: u16,
    /// Recording preference only. A detected or reopened draft is not a manual choice.
    pub selected_meter: Option<Meter>,
    pub tap_timestamps_ms: Vec<u64>,
    pub multi_selected_ids: BTreeSet<String>,
    pub pinned_bars: Vec<u32>,
    pub selected_bar: u32,
    pub preroll_enabled: bool,
    pub selected_input_device: Option<String>,
    pub input_devices: Vec<AudioDeviceInfo>,
    pub recording_feedback: RecordingFeedback,
    pub waveform_source_label: String,
    pub recent_errors: Vec<ErrorCode>,
    pub last_error: Option<HumfolioError>,
    pub(crate) player: Option<AudioPlayer>,
    pub(crate) recorder: Option<AudioRecorder>,
    pub(crate) playback_origin_sec: f64,

    pub(crate) subprocess_worker: Option<SubprocessWorkerClient>,
    pub(crate) jobs: BackgroundJobManager,
    pub(crate) playback_position: crate::playback::PlaybackPosition,
    pub(crate) stems: humfolio_synth::StemCache,
}

impl AppController {
    pub fn open(data_dir: DataDir, os_locales: Vec<String>) -> Result<Self> {
        let prefs = data_dir.load_ui_preferences();
        let (active_sf2, active_sf2_label) = discover_local_sf2(&data_dir);
        let (service, _sweep) = ProjectService::open(data_dir)?;
        Ok(Self {
            service,
            prefs,
            preferences_unsaved: false,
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
            arrange_density: ArrangeDensity::Balanced,
            harmony_flavor: HarmonyFlavor::PopColor,
            custom_instrumentation: None,
            variation_counter: 1,
            lead_timbre: LeadTimbre::Piano,
            transcription_sensitivity: TranscriptionSensitivity::Balanced,
            active_sf2,
            active_sf2_label,
            audition_source: AuditionSource::PianoGuide,
            selected_bpm: 96,
            selected_meter: None,
            tap_timestamps_ms: Vec::new(),
            multi_selected_ids: BTreeSet::new(),
            pinned_bars: Vec::new(),
            selected_bar: 1,
            preroll_enabled: false,
            selected_input_device: None,
            input_devices: Vec::new(),
            recording_feedback: RecordingFeedback::Idle,
            waveform_source_label: String::new(),
            recent_errors: Vec::new(),
            last_error: None,
            player: None,
            recorder: None,
            playback_origin_sec: 0.0,

            #[cfg(not(target_os = "ios"))]
            subprocess_worker: SubprocessWorkerClient::discover_sibling().or_else(|| {
                let exe = std::env::current_exe().ok()?;
                (exe.file_stem()? == "humfolio-desktop").then(|| SubprocessWorkerClient::new(exe))
            }),
            #[cfg(target_os = "ios")]
            subprocess_worker: None,
            jobs: Default::default(),
            stems: Default::default(),
            playback_position: Default::default(),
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
        self.player.as_ref().map_or(0.0, |p| {
            self.playback_origin_sec + p.current_frame_48k() as f64 / SAMPLE_RATE as f64
        })
    }

    pub fn active_duration_sec(&self) -> f64 {
        self.active_decoded
            .as_ref()
            .map_or(20.0, |d| d.frame_count as f64 / SAMPLE_RATE as f64)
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

    pub fn count_in_remaining_sec(&self) -> f64 {
        self.recorder
            .as_ref()
            .map_or(0.0, AudioRecorder::count_in_remaining_sec)
    }

    pub fn recording_wall_sec(&self) -> f64 {
        self.recorder
            .as_ref()
            .map_or(0.0, AudioRecorder::wall_elapsed_sec)
    }

    pub fn recording_peak_rms(&self) -> f32 {
        self.recorder
            .as_ref()
            .map_or(0.0, AudioRecorder::live_peak_rms)
    }

    pub fn recording_device_name(&self) -> String {
        self.recorder
            .as_ref()
            .map(|r| r.device_name().to_string())
            .or_else(|| self.selected_input_device.clone())
            .unwrap_or_else(|| "Default Microphone".to_string())
    }

    pub fn recording_live_peaks(&self) -> Vec<(f32, f32)> {
        self.recorder
            .as_ref()
            .map_or_else(Vec::new, AudioRecorder::live_waveform_peaks)
    }

    pub fn recording_stream_lost(&self) -> bool {
        self.recorder
            .as_ref()
            .is_some_and(AudioRecorder::is_stream_lost)
    }

    pub fn recording_stream_error(&self) -> Option<String> {
        self.recorder
            .as_ref()
            .and_then(AudioRecorder::last_stream_error)
    }

    /// Explicitly refresh cached audio input devices without querying CoreAudio on every render frame.
    pub fn refresh_input_devices(&mut self) -> Result<usize> {
        let devs = list_input_devices()?;
        let count = devs.len();
        self.input_devices = devs;
        Ok(count)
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
        self.save_preferences();
    }

    /// Switch score view (`PitchRoll` / `Staff`): NEVER mutates `Project`, `rev`, playback, or selection (`I-08 / T-U02`).
    pub fn switch_view(&mut self, view: ScoreView) {
        self.prefs.view = view;
        self.save_preferences();
    }

    /// Toggle A-G note names (`01 R13 / I-08`).
    pub fn toggle_note_names(&mut self) {
        self.prefs.show_note_names = !self.prefs.show_note_names;
        self.save_preferences();
    }

    pub fn preferences_unsaved(&self) -> bool {
        self.preferences_unsaved
    }

    /// Keep changes active for this session and let the UI retry the entire set.
    pub fn save_preferences(&mut self) {
        match self.service.data_dir().save_ui_preferences(&self.prefs) {
            Ok(()) => self.preferences_unsaved = false,
            Err(err) => {
                self.preferences_unsaved = true;
                self.record_error(&err);
            }
        }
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

    pub fn current_snapshot(&self) -> Result<ProjectSnapshot> {
        let pid = self
            .active_project_id
            .as_deref()
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "no active project"))?;
        self.service.get_live_snapshot(pid)
    }

    /// Load a local `.sf2` SoundFont bank for both audition playback and WAV export.
    pub fn load_sf2_bank(&mut self, path: &Path) -> Result<String> {
        let bank = Sf2Bank::from_path(path)?;
        let label = path
            .file_name()
            .and_then(|s| s.to_str())
            .map_or_else(|| "Custom SoundFont.sf2".to_string(), str::to_string);
        self.stop_audio();
        self.active_sf2 = Some(Arc::new(bank));
        self.active_sf2_label = label.clone();
        Ok(label)
    }

    /// Clear any loaded `.sf2` bank and revert to the upgraded built-in synthesizer.
    pub fn clear_sf2_bank(&mut self) {
        self.stems.clear();
        self.active_sf2 = None;
        self.active_sf2_label.clear();
        if let Err(err) = self.refresh_playback() {
            self.record_error(&err);
        }
    }

    /// Select the next unconfirmed doubt note in the active draft (wrapping around).
    pub fn select_next_doubt(&mut self) -> Option<String> {
        let snap = self.current_snapshot().ok()?;
        let did = snap.project.active_draft_id.as_deref()?;
        let draft = snap.drafts.iter().find(|d| d.draft_id == did)?;
        let doubts: Vec<&str> = draft
            .notes
            .iter()
            .filter(|n| !n.doubt_reasons.is_empty() && !n.confirmed_doubt)
            .map(|n| n.event_id.as_str())
            .collect();
        if doubts.is_empty() {
            return None;
        }
        let next_idx = self
            .session
            .selected_event_id
            .as_deref()
            .and_then(|cur| doubts.iter().position(|&id| id == cur))
            .map_or(0, |i| (i + 1) % doubts.len());
        let chosen = doubts[next_idx].to_string();
        self.session.selected_event_id = Some(chosen.clone());
        self.multi_selected_ids.clear();
        self.multi_selected_ids.insert(chosen.clone());
        Some(chosen)
    }

    /// Mark every currently flagged doubt note in the active draft as confirmed.
    pub fn confirm_all_doubts(&mut self) -> Result<usize> {
        let snap = self.current_snapshot()?;
        let did =
            snap.project.active_draft_id.as_deref().ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "no active draft")
            })?;
        let ids: Vec<String> = snap
            .drafts
            .iter()
            .find(|d| d.draft_id == did)
            .map(|d| {
                d.notes
                    .iter()
                    .filter(|n| !n.doubt_reasons.is_empty() && !n.confirmed_doubt)
                    .map(|n| n.event_id.clone())
                    .collect()
            })
            .unwrap_or_default();
        let count = ids.len();
        for event_id in ids {
            self.apply_edit(humfolio_core::EditOp::ConfirmDoubt { event_id })?;
        }
        Ok(count)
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

    /// Dismissing the native confirmation dialog must leave the project and playback intact.
    #[cfg(not(target_os = "ios"))]
    pub fn delete_saved_project(
        &mut self,
        project_id: &str,
        decision: rfd::MessageDialogResult,
    ) -> Result<()> {
        if decision != rfd::MessageDialogResult::Yes {
            return Ok(());
        }
        self.delete_saved_project_confirmed(project_id)
    }

    /// Permanently delete a saved project after explicit user confirmation.
    pub fn delete_saved_project_confirmed(&mut self, project_id: &str) -> Result<()> {
        if self.active_project_id.as_deref() == Some(project_id) {
            self.cancel_async_job()?;
        }
        self.service
            .delete_project(&crate::workflow::new_req(), project_id, true)?;
        if self.active_project_id.as_deref() == Some(project_id) {
            self.detach_project();
            self.active_decoded = None;
            self.active_source_path = None;
            self.active_waveform = None;
            self.waveform_source_label.clear();
            self.trim_start_sec = 0.0;
            self.trim_end_sec = 20.0;
            self.step = StepPage::Record;
        }
        Ok(())
    }

    pub fn open_saved_project(&mut self, project_id: &str) -> Result<ProjectSnapshot> {
        self.stop_audio();
        self.cancel_async_job()?;
        let snap = self.service.open_project(project_id)?;
        self.detach_project();
        self.active_decoded = None;
        self.active_waveform = None;
        self.active_source_path = None;
        self.waveform_source_label.clear();
        self.active_project_id = Some(snap.project.project_id.clone());
        // The saved blob already starts at the selected origin. Never replay a
        // previous project's take if a file has been moved or is unreadable.
        if let Some(clip) = snap
            .clips
            .iter()
            .find(|c| Some(&c.clip_id) == snap.project.active_clip_id.as_ref())
        {
            let path = self
                .service
                .data_dir()
                .project_clips_dir(project_id)
                .join(format!("{}.f32.pcm", clip.clip_id));
            if let Ok(bytes) = std::fs::read(path) {
                if clip.validate().is_ok()
                    && bytes.len() as u64 == clip.frame_count * u64::from(clip.channels) * 4
                {
                    let decoded = DecodedAudio {
                        sample_rate: SAMPLE_RATE,
                        channels: clip.channels,
                        frame_count: clip.frame_count,
                        interleaved: bytes
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .map(|b| f32::from_le_bytes(*b))
                            .collect(),
                    };
                    if let Ok(mut prep) = humfolio_media::prepare_clip_selection(
                        &decoded,
                        project_id,
                        &clip.clip_id,
                        0,
                        clip.frame_count,
                        clip.origin_kind,
                        clip.created_at,
                    ) {
                        if prep.source_clip.sha256 == clip.sha256 {
                            prep.source_clip = clip.clone();
                            self.active_waveform = Some(build_waveform_summary(
                                &decoded.interleaved,
                                usize::from(clip.channels),
                                120,
                            ));
                            self.trim_start_sec = 0.0;
                            self.trim_end_sec = clip.duration_sec();
                            self.waveform_source_label = snap.project.title.clone();
                            self.active_decoded = Some(Arc::new(decoded));
                            self.active_prepared_clip = Some(Arc::new(prep));
                        }
                    }
                }
            }
        }
        if let Some(d) = snap
            .drafts
            .iter()
            .find(|d| Some(&d.draft_id) == snap.project.active_draft_id.as_ref())
        {
            self.selected_bpm = d.bpm;
        }
        if let Some(a) = snap
            .arrangements
            .iter()
            .find(|a| Some(&a.arrangement_id) == snap.project.active_arrangement_id.as_ref())
        {
            self.restore_mix_settings(a);
        }
        self.step = if snap.project.status == humfolio_core::ProjectStatus::Locked {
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
                return render_pitch_roll_selection(
                    &d.notes,
                    d.meter,
                    d.pickup_ticks,
                    d.key_sig,
                    self.prefs.show_note_names,
                    |id| {
                        self.session.selected_event_id.as_deref() == Some(id)
                            || self.multi_selected_ids.contains(id)
                    },
                    visible_tick_range,
                    840,
                    220,
                    None,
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

fn discover_local_sf2(data_dir: &DataDir) -> (Option<Arc<Sf2Bank>>, String) {
    let dir = data_dir.root().join("soundfonts");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return (None, String::new());
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("sf2"))
        })
        .collect();
    paths.sort();
    for path in paths {
        if let Ok(bank) = Sf2Bank::from_path(&path) {
            let label = path
                .file_name()
                .and_then(|s| s.to_str())
                .map_or_else(|| "Local SoundFont.sf2".to_string(), str::to_string);
            return (Some(Arc::new(bank)), label);
        }
    }
    (None, String::new())
}

#[cfg(test)]
mod tests;
