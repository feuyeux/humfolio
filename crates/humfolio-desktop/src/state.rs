#![forbid(unsafe_code)]

//! Single-source-of-truth desktop controller enforcing 3-layer state isolation (`I-08 / 03 §5.2`):
//! 1. `UiPreferences` (device-local: language, PitchRoll/Staff view, note names)
//! 2. `EditorSession` + `TransportClock` (transient: selection, cursor, loop, playback)
//! 3. `ProjectService` (authoritative project/clip/draft/melody/arrangement/export transactions)

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use humfolio_audio::{AuditionSource, TransportClock};
use humfolio_core::arrange::{generate_arrangement, ArrangeParams};
use humfolio_core::quantize::{
    build_beat_map_from_quantize, quantize_raw_notes, QuantizeOptions,
};
use humfolio_core::{
    resolve_locale, Arrangement, BeatMap, DoubtReason, Draft, EditOp, EditorSession, ErrorCode,
    ExportFormat, ExportRecord, HumfolioError, KeySignature, Locale, Melody, MessageCatalog,
    Meter, OriginKind, PlaybackMode, Result, ScoreNote, ScoreView, Style,
    UiPreferences, SAMPLE_RATE,
};
use humfolio_infer::{LocalYinTranscriber, ModelConfig, WorkerSupervisor};
use humfolio_media::{decode_file_to_48k, prepare_clip_selection, DecodedAudio, PreparedClip};
use humfolio_project::{ArrangeRequest, DataDir, ProjectService, ProjectSnapshot};
use humfolio_score::{
    encode_wav_24bit_stereo, export_midi, export_musicxml, export_staff_pdf, render_pitch_roll_svg,
    render_staff_svg,
};
use humfolio_synth::{render_arrangement_offline, MixBusMode};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepPage {
    Record,
    Edit,
    Arrange,
    Export,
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
    pub active_prepared_clip: Option<PreparedClip>,
    pub playback_mode: PlaybackMode,
    pub active_style: Style,
    pub pinned_bars: Vec<u32>,
    pub last_error: Option<HumfolioError>,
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
            active_prepared_clip: None,
            playback_mode: PlaybackMode::SteadyTempo,
            active_style: Style::PianoBallad,
            pinned_bars: Vec::new(),
            last_error: None,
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

    /// Load the reproducible 8-bar built-in demo (`03 §1` / `§6`: 6th note `onset=2400, dur=480, pitch=68` flagged).
    pub fn load_builtin_demo(&mut self) -> Result<String> {
        let title = self.catalog().demo_title;
        let prj = self.service.create_project(&new_req(), Some(title))?;
        let pid = prj.project_id.clone();

        // Synthesize 20 s demo vocal clip (48 kHz mono)
        let total_frames = 20 * SAMPLE_RATE;
        let mut pcm = vec![0.0f32; total_frames as usize];
        let notes_spec = demo_notes();
        for n in &notes_spec {
            let hz = 440.0 * 2.0f64.powf((f64::from(if n.event_id == "n6" { 67 } else { n.pitch }) - 69.0) / 12.0);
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
        let prep = prepare_clip_selection(
            &decoded,
            &pid,
            "clip_demo",
            0,
            total_frames,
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
        let arr = self.run_arrange_for_locked(&pid, rev_locked, &mel, style, seed, vec![], vec![], None)?;
        self.active_style = style;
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
                // ALWAYS prints 5-line Staff even if user is in PitchRoll with names hidden (`I-08 / T-U03`)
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
        self.service.complete_export_job(&job.job_id, record, &bytes)?;
        Ok(output_path.to_path_buf())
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
                    return render_staff_svg(mel, chords, &snap.project.title, 4).unwrap_or_default();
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
        // Default: visible-window PitchRoll SVG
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

    /// Start normal playback (`I-08`: preserved across language/view switches).
    pub fn play_normal(&mut self, source: AuditionSource) {
        self.session.playing = true;
        self.session.ab_comparing = false;
        self.clock.start_normal(source, self.session.loop_range);
    }

    /// Attach a `BeatMap` directly from a `QuantizeOptions` tap pass onto the active locked melody.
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
}

fn demo_notes() -> Vec<ScoreNote> {
    // 8-bar melody featuring the cross-end assertion 6th note (`onsetTick=2400, durationTick=480, pitch=68 -> 67`)
    let data: &[(u8, u64, u64)] = &[
        (64, 0, 480),
        (67, 480, 480),
        (69, 960, 480),
        (67, 1440, 480),
        (64, 1920, 480),
        (68, 2400, 480), // 6th note deliberately +1 semitone (G#4) with doubt cue (`03 §1 / §6`)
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
