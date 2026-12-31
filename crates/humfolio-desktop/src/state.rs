#![forbid(unsafe_code)]

//! Single-source-of-truth desktop controller enforcing 3-layer state isolation (`I-08 / 03 §5.2`):
//! 1. `UiPreferences` (device-local: language, PitchRoll/Staff view, note names)
//! 2. `EditorSession` + `TransportClock` + live CPAL `AudioPlayer`/`AudioRecorder`
//! 3. `ProjectService` (authoritative project/clip/draft/melody/arrangement/export transactions)

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use humfolio_audio::{
    list_input_devices, list_output_devices, render_preroll_click_48k, AudioDeviceInfo,
    AudioPlayer, AudioRecorder, AuditionSource, RecordedTake, TransportClock,
};
use humfolio_core::{
    resolve_locale, ArrangeDensity, Arrangement, BackingTrackSpec, Draft, EditorSession, ErrorCode,
    HarmonyFlavor, HumfolioError, LeadTimbre, Locale, Melody, MessageCatalog, Meter, PlaybackMode,
    Project, Result, ScoreView, Style, UiPreferences, SAMPLE_RATE,
};
use humfolio_infer::{
    LocalYinTranscriber, SubprocessWorkerClient, TranscriptionSensitivity, WorkerSupervisor,
};
use humfolio_media::{build_waveform_summary, DecodedAudio, PreparedClip, WaveformSummary};
use humfolio_project::{DataDir, ProjectService, ProjectSnapshot};
use humfolio_score::{render_pitch_roll_selection, render_staff_svg};
use humfolio_synth::{
    render_arrangement_offline_with_lead, render_melody_only_offline, MixBusMode, Sf2Bank,
};
use serde::{Deserialize, Serialize};

use crate::async_job::ActiveAsyncJob;
use crate::workflow::mono_or_stereo_to_stereo;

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
    pub active_decoded: Option<DecodedAudio>,
    pub active_source_path: Option<PathBuf>,
    pub active_waveform: Option<WaveformSummary>,
    pub trim_start_sec: f64,
    pub trim_end_sec: f64,
    pub active_prepared_clip: Option<PreparedClip>,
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
    pub(crate) worker: WorkerSupervisor,
    pub(crate) subprocess_worker: Option<SubprocessWorkerClient>,
    pub(crate) active_job: Option<ActiveAsyncJob>,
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
            worker: WorkerSupervisor::new(Arc::new(LocalYinTranscriber)),
            subprocess_worker: SubprocessWorkerClient::discover_sibling(),
            active_job: None,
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

    /// Start real microphone capture via CPAL (`01 R01` — permission requested ONLY here).
    pub fn start_recording(&mut self) -> Result<()> {
        self.stop_audio();
        if self.input_devices.is_empty() {
            if let Ok(devs) = list_input_devices() {
                self.input_devices = devs;
            }
        }
        // Get microphone permission before starting the count-in. Device setup can take
        // several seconds, and a failed click must not discard part of the user's take.
        let capture =
            AudioRecorder::start(self.selected_input_device.as_deref()).and_then(|mut rec| {
                if self.preroll_enabled {
                    let click = render_preroll_click_48k(
                        self.selected_bpm,
                        self.count_in_meter().beats_per_bar(),
                    );
                    let stereo = mono_or_stereo_to_stereo(&click, 1);
                    let player = AudioPlayer::start_stereo_48k(Arc::new(stereo), 0, None, None)?;
                    rec.mark_count_in(click.len() as u64);
                    self.player = Some(player);
                }
                Ok(rec)
            });
        match capture {
            Ok(rec) => {
                self.recording_feedback = RecordingFeedback::Recording;
                self.recorder = Some(rec);
                Ok(())
            }
            Err(err) => {
                self.recording_feedback = RecordingFeedback::Failed(err.message.clone());
                self.record_error(&err);
                Err(err)
            }
        }
    }

    /// Stop recording, release microphone immediately, and load take for trimming (`01 R01`).
    pub fn stop_recording(&mut self) -> Result<f64> {
        self.stop_audio();
        let rec = self.recorder.take().ok_or_else(|| {
            HumfolioError::new(ErrorCode::InvalidTransition, "not currently recording")
        })?;
        self.accept_recording(rec.stop_and_take())
    }

    fn accept_recording(&mut self, take: RecordedTake) -> Result<f64> {
        let musical_frames = take.frame_count.saturating_sub(take.downbeat_frame);
        let dur_sec = musical_frames as f64 / SAMPLE_RATE as f64;
        if take.downbeat_frame > 0 && musical_frames == 0 {
            self.recording_feedback = RecordingFeedback::Cancelled;
            return Err(HumfolioError::new(
                ErrorCode::ClipRange,
                "recording stopped during count-in",
            ));
        }
        // Core Audio can deliver zero-filled buffers when microphone access is blocked.
        // Reject digital silence before detaching the previous take, but keep quiet audio.
        if take.frame_count == 0 || take.peak_rms == 0.0 {
            self.recording_feedback = RecordingFeedback::CaptureEmpty {
                device_name: take.device_name,
                stream_error: take.stream_error,
            };
            let err = HumfolioError::new(
                if take.stream_interrupted {
                    ErrorCode::DeviceLost
                } else {
                    ErrorCode::MicDenied
                },
                "No microphone signal. Check the input device and microphone permissions.",
            );
            self.record_error(&err);
            return Err(err);
        }

        if musical_frames < 5 * SAMPLE_RATE && self.active_decoded.is_some() {
            self.recording_feedback = RecordingFeedback::CapturedTooShort {
                dur_sec,
                peak_rms: take.peak_rms,
                device_name: take.device_name,
            };
            let err = HumfolioError::new(
                ErrorCode::ClipRange,
                format!("recording too short ({dur_sec:.1}s < 5.0s minimum)"),
            );
            self.record_error(&err);
            return Err(err);
        }

        self.detach_project();
        // Always update the visible waveform so the user sees what was actually recorded.
        self.active_waveform = Some(build_waveform_summary(
            &take.pcm_48k,
            usize::from(take.channels),
            120,
        ));
        self.waveform_source_label = format!("{} ({dur_sec:.1}s)", take.device_name);

        let decoded = DecodedAudio {
            sample_rate: SAMPLE_RATE,
            channels: take.channels,
            interleaved: take.pcm_48k,
            frame_count: take.frame_count,
        };
        // Keep the entire take available for pickups. Preview and analysis start on the
        // downbeat unless the user explicitly moves the trim handle into pre-roll.
        self.trim_start_sec = take.downbeat_frame as f64 / SAMPLE_RATE as f64;
        self.trim_end_sec = self.trim_start_sec + dur_sec.min(120.0);
        self.active_decoded = Some(decoded);
        self.active_prepared_clip = None;
        self.active_source_path = None;
        if musical_frames < 5 * SAMPLE_RATE {
            // A short first take can still be heard even though analysis needs five seconds.
            self.recording_feedback = RecordingFeedback::CapturedTooShort {
                dur_sec,
                peak_rms: take.peak_rms,
                device_name: take.device_name,
            };
        } else if take.peak_rms < 0.003 {
            self.recording_feedback = RecordingFeedback::CapturedSilent {
                dur_sec,
                device_name: take.device_name,
            };
        } else {
            self.recording_feedback = RecordingFeedback::CapturedReady {
                dur_sec,
                peak_rms: take.peak_rms,
                device_name: take.device_name,
            };
        }
        Ok(dur_sec)
    }

    /// Cancel active recording without overwriting previous clip (`03 P02`).
    pub fn cancel_recording(&mut self) {
        self.stop_audio();
        self.recorder.take();
        self.recording_feedback = RecordingFeedback::Cancelled;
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

    /// Slice the active decoded recording/import to `[trim_start_sec, trim_end_sec]` as stereo 48 kHz PCM.
    pub fn selection_preview_stereo_48k(&self) -> Result<(Vec<f32>, f64)> {
        let decoded = self.active_decoded.as_ref().ok_or_else(|| {
            HumfolioError::new(
                ErrorCode::ClipRange,
                "no recording or imported audio loaded",
            )
        })?;
        let ch = usize::from(decoded.channels.max(1));
        let total_frames = decoded.interleaved.len() / ch;
        let start_f = ((self.trim_start_sec.max(0.0) * SAMPLE_RATE as f64).round() as usize)
            .min(total_frames);
        let end_f =
            ((self.trim_end_sec.max(0.0) * SAMPLE_RATE as f64).round() as usize).min(total_frames);
        if end_f <= start_f {
            return Err(HumfolioError::new(
                ErrorCode::ClipRange,
                "selected audio range is empty",
            ));
        }
        let slice = &decoded.interleaved[start_f * ch..end_f * ch];
        let stereo = mono_or_stereo_to_stereo(slice, decoded.channels);
        let origin_sec = start_f as f64 / SAMPLE_RATE as f64;
        Ok((stereo, origin_sec))
    }

    /// Play back the currently selected `[trim_start_sec, trim_end_sec]` segment for listening confirmation.
    pub fn play_selection_preview(&mut self) -> Result<()> {
        self.stop_audio();
        let (stereo, origin_sec) = self.selection_preview_stereo_48k()?;
        self.audition_source = AuditionSource::VocalRaw;
        self.play_normal(AuditionSource::VocalRaw);
        self.playback_origin_sec = origin_sec;
        match AudioPlayer::start_stereo_48k(Arc::new(stereo), 0, None, None) {
            Ok(player) => {
                self.player = Some(player);
                Ok(())
            }
            Err(err) => {
                self.stop_audio();
                self.record_error(&err);
                Err(err)
            }
        }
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
        self.stop_audio();
        self.active_sf2 = None;
        self.active_sf2_label.clear();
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

    /// Audition ONLY the locked lead melody rendered with `self.lead_timbre` (never modifies backing export).
    pub fn play_melody_only(&mut self) -> Result<()> {
        self.stop_audio();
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
            HumfolioError::new(ErrorCode::InvalidTransition, "no melody ready to audition")
        })?;
        let bm = snap.active_beat_map();
        let rendered = render_melody_only_offline(
            &mel,
            self.playback_mode,
            bm,
            self.lead_timbre,
            self.active_sf2.as_deref(),
            None,
        )?;
        self.audition_source = AuditionSource::PianoGuide;
        self.play_normal(AuditionSource::PianoGuide);
        match AudioPlayer::start_stereo_48k(Arc::new(rendered.stereo_interleaved), 0, None, None) {
            Ok(player) => {
                self.player = Some(player);
                Ok(())
            }
            Err(err) => {
                self.stop_audio();
                self.record_error(&err);
                Err(err)
            }
        }
    }

    /// One renderer for playback and WAV delivery, including the chosen lead and sound bank.
    pub(crate) fn render_mix(
        &self,
        mel: &Melody,
        arr: &Arrangement,
        bus: MixBusMode,
        map: Option<&humfolio_core::BeatMap>,
    ) -> Result<humfolio_synth::RenderedAudio> {
        let vocal = self
            .active_prepared_clip
            .as_ref()
            .filter(|_| bus == MixBusMode::VocalMix);
        render_arrangement_offline_with_lead(
            mel,
            arr,
            self.playback_mode,
            bus,
            map,
            vocal.map(|p| p.clip_pcm_48k.as_slice()),
            vocal.map_or(1, |p| p.source_clip.channels),
            self.active_sf2.as_deref(),
            None,
            self.lead_timbre,
        )
    }

    /// Play audible preview through real CPAL `AudioPlayer` (stops prior playback cleanly).
    pub fn play_audible_preview(&mut self, source: AuditionSource) -> Result<()> {
        if source == AuditionSource::VocalRaw
            && (self.step == StepPage::Record || self.active_prepared_clip.is_none())
            && self.active_decoded.is_some()
        {
            return self.play_selection_preview();
        }
        self.stop_audio();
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
                        density: Default::default(),
                        harmony_flavor: Default::default(),
                        lead_timbre: Default::default(),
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
                let bm = snap.active_beat_map();
                self.render_mix(&mel, &arr, bus, bm)?.stereo_interleaved
            }
        };

        let player = AudioPlayer::start_stereo_48k(Arc::new(stereo), 0, None, None)?;
        self.audition_source = source;
        self.play_normal(source);
        self.player = Some(player);
        Ok(())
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
            self.active_sf2.as_deref(),
            None,
        )?;
        let combined = AudioPlayer::build_ab_compare_buffer_48k(
            vocal_seg,
            prep.source_clip.channels,
            &piano.stereo_interleaved,
            220,
        );
        let player = AudioPlayer::start_stereo_48k(Arc::new(combined), 0, None, None)?;
        let end_tick = draft.notes.last().and_then(|n| n.end_tick()).unwrap_or(end);
        self.clock
            .start_ab_compare(target_id, start, end - start, end_tick);
        self.session.ab_comparing = true;
        self.session.playing = false;
        self.player = Some(player);
        Ok(())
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
        if let Some(p) = self.player.take() {
            p.stop();
        }
        self.playback_origin_sec = 0.0;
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

    /// Dismissing the native confirmation dialog must leave the project and playback intact.
    pub fn delete_saved_project(
        &mut self,
        project_id: &str,
        decision: rfd::MessageDialogResult,
    ) -> Result<()> {
        if decision != rfd::MessageDialogResult::Yes {
            return Ok(());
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
                            self.active_decoded = Some(decoded);
                            self.active_prepared_clip = Some(prep);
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
                    780,
                    220,
                    self.playhead_tick(),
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
mod tests {
    use super::*;

    #[test]
    fn failed_preference_writes_are_visible_and_retryable() {
        let tmp = tempfile::tempdir().unwrap();
        let dd = DataDir::at(tmp.path().into()).unwrap();
        let mut app = AppController::open(dd.clone(), vec![]).unwrap();
        // A directory at the file path forces atomic rename to fail on every OS.
        std::fs::create_dir(dd.ui_preferences_path()).unwrap();
        app.switch_language(Locale::Es);
        app.switch_view(ScoreView::Staff);
        app.toggle_note_names();
        assert!(app.preferences_unsaved());
        assert_eq!(app.recent_errors, vec![ErrorCode::StorageFull; 3]);
        std::fs::remove_dir(dd.ui_preferences_path()).unwrap();
        app.save_preferences();
        assert!(!app.preferences_unsaved());
        assert_eq!(&dd.load_ui_preferences(), app.prefs());
    }

    #[test]
    fn deletion_requires_explicit_confirmation_and_clears_the_active_take() {
        use rfd::MessageDialogResult::{Cancel, No, Yes};
        let tmp = tempfile::tempdir().unwrap();
        let dd = DataDir::at(tmp.path().into()).unwrap();
        let mut app = AppController::open(dd.clone(), vec![]).unwrap();
        let id = app.load_builtin_demo().unwrap();
        app.service.save_project(&id, "Demo").unwrap();
        for decision in [No, Cancel] {
            app.delete_saved_project(&id, decision).unwrap();
            assert!(dd.project_db_path(&id).exists());
            assert_eq!(app.active_project_id.as_ref(), Some(&id));
            assert!(app.active_prepared_clip.is_some());
        }
        app.delete_saved_project(&id, Yes).unwrap();
        assert!(!dd.project_dir(&id).exists());
        assert!(app.active_project_id.is_none());
        assert!(app.active_prepared_clip.is_none());
        assert!(app.active_decoded.is_none());
        assert!(app.active_waveform.is_none());
        assert!(app.session.selected_event_id.is_none());
        assert_eq!(app.step, StepPage::Record);
    }

    fn take(seconds: u64, level: f32) -> RecordedTake {
        let frame_count = seconds * SAMPLE_RATE;
        RecordedTake {
            pcm_48k: vec![level; frame_count as usize],
            channels: 1,
            native_sample_rate: SAMPLE_RATE,
            frame_count,
            downbeat_frame: 0,
            peak_rms: level,
            device_name: "Test mic".into(),
            dropped_samples: 0,
            stream_interrupted: false,
            stream_error: None,
        }
    }

    #[test]
    fn count_in_stays_available_for_pickups_but_is_outside_default_selection() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app =
            AppController::open(DataDir::at(tmp.path().join("appdata")).unwrap(), vec![]).unwrap();
        let mut recording = take(7, 0.2);
        recording.downbeat_frame = 2 * SAMPLE_RATE;
        recording.pcm_48k[..recording.downbeat_frame as usize].fill(0.1);
        assert_eq!(app.accept_recording(recording).unwrap(), 5.);
        assert_eq!(app.active_duration_sec(), 7.);
        let (stereo, origin) = app.selection_preview_stereo_48k().unwrap();
        assert_eq!(origin, 2.);
        assert_eq!(stereo.len(), 480_000);
        assert!(stereo.iter().all(|&s| s == 0.2));
        app.nudge_trim_start(-0.25);
        assert_eq!(app.selection_preview_stereo_48k().unwrap().0[0], 0.1);
        let mut too_short = take(6, 0.5);
        too_short.downbeat_frame = 2 * SAMPLE_RATE;
        assert_eq!(
            app.accept_recording(too_short).unwrap_err().code,
            ErrorCode::ClipRange
        );
        assert_eq!(app.active_duration_sec(), 7.);
    }

    #[test]
    fn silent_capture_keeps_previous_audio_and_project() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app =
            AppController::open(DataDir::at(tmp.path().join("appdata")).unwrap(), vec![]).unwrap();
        for duration in [0, 6] {
            let err = app.accept_recording(take(duration, 0.0)).unwrap_err();
            assert_eq!(err.code, ErrorCode::MicDenied);
            assert!(app.active_decoded.is_none());
            assert!(matches!(
                app.recording_feedback,
                RecordingFeedback::CaptureEmpty { .. }
            ));
        }

        let project = app.load_builtin_demo().unwrap();
        let previous_label = app.waveform_source_label.clone();
        let previous = app.selection_preview_stereo_48k().unwrap();
        let err = app.accept_recording(take(6, 0.0)).unwrap_err();
        assert_eq!(err.code, ErrorCode::MicDenied);
        assert_eq!(app.active_project_id.as_ref(), Some(&project));
        assert_eq!(app.waveform_source_label, previous_label);
        assert_eq!(app.selection_preview_stereo_48k().unwrap(), previous);
    }

    #[test]
    fn quiet_capture_is_still_playable() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app =
            AppController::open(DataDir::at(tmp.path().join("appdata")).unwrap(), vec![]).unwrap();
        assert_eq!(app.accept_recording(take(5, 0.001)).unwrap(), 5.0);
        assert!(matches!(
            app.recording_feedback,
            RecordingFeedback::CapturedSilent { .. }
        ));
        let (stereo, _) = app.selection_preview_stereo_48k().unwrap();
        assert_eq!(stereo.len(), 480_000);
        assert!(stereo.iter().all(|sample| *sample == 0.001));
    }
}
