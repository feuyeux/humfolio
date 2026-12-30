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
        let active = snap.active_beat_map();
        if beat_map.is_some_and(|requested| Some(requested) != active) {
            return Err(HumfolioError::new(
                ErrorCode::InvalidBeatMap,
                "BeatMap is stale or incomplete",
            ));
        }
        let beat_map =
            active.filter(|_| self.playback_mode == humfolio_core::PlaybackMode::FollowVocal);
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

        let rendered = (|| -> Result<Vec<u8>> {
            Ok(match format {
                ExportFormat::Pdf => {
                    export_staff_pdf(mel, arr.map(|a| a.chords.as_slice()), &snap.project.title)?
                }
                ExportFormat::MusicXml => {
                    export_musicxml(mel, arr.map(|a| a.chords.as_slice()), &snap.project.title)?
                        .into_bytes()
                }
                ExportFormat::Midi => export_midi(mel, arr, &snap.project.title)?,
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
                    encode_wav_24bit_stereo(&self.render_mix(mel, a, bus, beat_map)?)?
                }
            })
        })();
        let bytes = match rendered {
            Ok(bytes) => bytes,
            Err(err) => {
                self.service.fail_job(&job.job_id, err.code)?;
                return Err(err);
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
            created_at: crate::workflow::creation_time(),
        };
        self.service
            .complete_export_job(&job.job_id, record, &bytes)?;
        Ok(output_path.to_path_buf())
    }

    /// Demo helper uses the same measured vocal timings and checks as the UI.
    pub fn build_demo_reliable_beat_map(&mut self) -> Result<BeatMap> {
        self.auto_align_beat_map_from_melody()
    }
}
