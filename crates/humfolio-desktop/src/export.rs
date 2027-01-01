#![forbid(unsafe_code)]

//! Atomic export workflows (`PDF / MusicXML / MIDI / 24-bit WAV`) and BeatMap helper on `AppController`.

use std::path::{Path, PathBuf};

use humfolio_core::{BeatMap, ErrorCode, ExportFormat, ExportRecord, HumfolioError, Result};
use humfolio_score::{encode_wav_24bit_stereo, export_midi, export_musicxml, export_staff_pdf};
use humfolio_synth::MixBusMode;
use uuid::Uuid;

use crate::state::AppController;
use crate::workflow::new_req;

impl AppController {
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
        self.start_export_async(format, output_path, beat_map)?;
        self.wait_for_background()?;
        Ok(output_path.to_owned())
    }

    pub fn start_export_async(
        &mut self,
        format: ExportFormat,
        output_path: &Path,
        beat_map: Option<&BeatMap>,
    ) -> Result<()> {
        self.require_idle()?;
        let snap = self.current_snapshot()?;
        let active = snap.active_beat_map();
        if beat_map.is_some_and(|requested| Some(requested) != active) {
            return Err(HumfolioError::new(
                ErrorCode::InvalidBeatMap,
                "BeatMap is stale or incomplete",
            ));
        }
        let map = active
            .filter(|_| self.playback_mode == humfolio_core::PlaybackMode::FollowVocal)
            .cloned();
        let map_id = map.as_ref().map(|b| b.map_id.as_str());

        let pid = snap.project.project_id;
        let mel_id = snap.project.active_melody_id.ok_or_else(|| {
            HumfolioError::new(ErrorCode::InvalidTransition, "lock melody before exporting")
        })?;
        let mel = snap
            .melodies
            .into_iter()
            .find(|m| m.melody_id() == mel_id)
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "melody missing"))?;
        let arr = snap
            .project
            .active_arrangement_id
            .as_deref()
            .and_then(|aid| {
                snap.arrangements
                    .into_iter()
                    .find(|a| a.arrangement_id == aid)
            });
        let job = self.service.submit_export(
            &new_req(),
            &pid,
            snap.project.rev,
            mel.melody_id(),
            arr.as_ref().map(|a| a.arrangement_id.as_str()),
            self.playback_mode,
            map_id,
            format,
            output_path,
        )?;
        let record = ExportRecord {
            export_id: format!("exp_{}", Uuid::new_v4().simple()),
            project_id: pid,
            melody_id: mel.melody_id().to_string(),
            arrangement_id: arr.as_ref().map(|a| a.arrangement_id.clone()),
            mode: self.playback_mode,
            map_id: map_id.map(str::to_string),
            format,
            output_path: output_path.to_string_lossy().to_string(),
            created_at: crate::workflow::creation_time(),
        };
        let staging = self.service.export_staging(output_path);

        let stems = self.stems.clone();
        let lead = self.lead_timbre;
        let bank = self.active_sf2.clone();
        let vocal = self
            .active_prepared_clip
            .clone()
            .filter(|_| format == ExportFormat::WavMix);
        let job_id = job.job_id.clone();
        self.schedule(
            crate::async_job::JobTaskKind::Export,
            Some(job),
            move |control| {
                control.checkpoint(15)?;
                let arr = arr.as_ref();
                let bytes = match format {
                    ExportFormat::Pdf => export_staff_pdf(
                        &mel,
                        arr.map(|a| a.chords.as_slice()),
                        &snap.project.title,
                    )?,
                    ExportFormat::MusicXml => export_musicxml(
                        &mel,
                        arr.map(|a| a.chords.as_slice()),
                        &snap.project.title,
                    )?
                    .into_bytes(),
                    ExportFormat::Midi => export_midi(&mel, arr, &snap.project.title)?,
                    ExportFormat::WavSong | ExportFormat::WavBacking | ExportFormat::WavMix => {
                        let a = arr.ok_or_else(|| {
                            HumfolioError::new(
                                ErrorCode::InvalidTransition,
                                "arrangement required for WAV",
                            )
                        })?;
                        let bus = match format {
                            ExportFormat::WavSong => MixBusMode::GuideAudition,
                            ExportFormat::WavMix => MixBusMode::VocalMix,
                            _ => MixBusMode::PureBacking,
                        };
                        let audio = stems
                            .with_cancel_token(std::sync::Arc::clone(&control.cancel))
                            .render_offline(
                                &mel,
                                a,
                                record.mode,
                                bus,
                                map.as_ref(),
                                vocal.as_ref().map(|v| v.clip_pcm_48k.as_slice()),
                                vocal.as_ref().map_or(1, |v| v.source_clip.channels),
                                bank.as_deref(),
                                None,
                                lead,
                            )?;
                        control.checkpoint(65)?;
                        encode_wav_24bit_stereo(&audio)?
                    }
                };
                control.checkpoint(80)?;
                validate_output(format, &mel, &bytes)?;
                control.checkpoint(90)?;
                let staged = staging.stage(&bytes)?;
                control.checkpoint(97)?;
                Ok(Box::new(move |app| {
                    let path = record.output_path.clone();
                    let event = app
                        .service
                        .complete_staged_export(&job_id, record, staged)?;
                    if event.state != humfolio_core::JobState::Succeeded {
                        return Err(HumfolioError::new(
                            ErrorCode::ExportFailed,
                            "export was not committed",
                        ));
                    }
                    Ok(path)
                }))
            },
        )
    }

    /// Demo helper uses the same measured vocal timings and checks as the UI.
    pub fn build_demo_reliable_beat_map(&mut self) -> Result<BeatMap> {
        self.auto_align_beat_map_from_melody()
    }
}

fn validate_output(format: ExportFormat, mel: &humfolio_core::Melody, bytes: &[u8]) -> Result<()> {
    use humfolio_score::{
        inspect_wav_header, parse_midi_melody_roundtrip, parse_musicxml_melody_roundtrip,
    };
    let invalid = || HumfolioError::new(ErrorCode::ExportFailed, "output validation failed");
    match format {
        ExportFormat::MusicXml => mel.verify_external_roundtrip(&parse_musicxml_melody_roundtrip(
            std::str::from_utf8(bytes).map_err(|_| invalid())?,
        )?),
        ExportFormat::Midi => {
            mel.verify_external_roundtrip(&parse_midi_melody_roundtrip(bytes)?.melody_notes)
        }
        ExportFormat::Pdf => {
            if !bytes.starts_with(b"%PDF-") || !bytes.trim_ascii_end().ends_with(b"%%EOF") {
                return Err(invalid());
            }
            Ok(())
        }
        _ => {
            let header = inspect_wav_header(bytes)?;
            if header.channels != 2
                || header.bits_per_sample != 24
                || header.sample_rate != 48_000
                || header.audio_format != 1
                || header.frame_count == 0
                || header.frame_count * 6 + 44 != bytes.len() as u64
            {
                return Err(invalid());
            }
            Ok(())
        }
    }
}
