#![forbid(unsafe_code)]

//! Atomic export workflows (`PDF / MusicXML / MIDI / 24-bit WAV`) and BeatMap helper on `AppController`.

use std::path::{Path, PathBuf};

use humfolio_core::quantize::{build_beat_map_from_quantize, quantize_raw_notes, QuantizeOptions};
use humfolio_core::{
    BeatMap, ErrorCode, ExportFormat, ExportRecord, HumfolioError, PlaybackMode, RawNote, Result,
    SAMPLE_RATE,
};
use humfolio_score::{encode_wav_24bit_stereo, export_midi, export_musicxml, export_staff_pdf};
use humfolio_synth::{render_arrangement_offline, MixBusMode};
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
                    self.active_sf2.as_deref(),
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
                    vocal.map_or(1, |v| v.1),
                    self.active_sf2.as_deref(),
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

    /// Attach a reliable `BeatMap` directly onto the active locked melody.
    pub fn build_demo_reliable_beat_map(&mut self) -> Result<BeatMap> {
        let snap = self.current_snapshot()?;
        let mel_id =
            snap.project.active_melody_id.clone().ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "no locked melody")
            })?;
        let mel = snap
            .melodies
            .iter()
            .find(|m| m.melody_id() == mel_id)
            .ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "locked melody not found")
            })?;
        let raw: Vec<_> = mel
            .notes()
            .iter()
            .map(|n| {
                let s_f = n.onset_tick * SAMPLE_RATE * 60 / (480 * u64::from(mel.bpm()));
                let e_f = (n.onset_tick + n.duration_tick) * SAMPLE_RATE * 60
                    / (480 * u64::from(mel.bpm()));
                RawNote {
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
