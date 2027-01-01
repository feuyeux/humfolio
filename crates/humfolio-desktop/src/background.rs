#![forbid(unsafe_code)]

//! Media preparation, isolated transcription and arrangement generation.
//! Every expensive step runs before the revision-fenced publication callback.

mod arrangement;
use crate::async_job::JobTaskKind;
use crate::workflow::{f32_slice_to_bytes, new_req};
use crate::{AppController, StepPage};

use humfolio_core::quantize::QuantizeOptions;
use humfolio_core::{ErrorCode, HumfolioError, JobState, OriginKind, Result, SAMPLE_RATE};
use humfolio_infer::{LocalYinTranscriber, ModelConfig, WorkerRequest};
use humfolio_media::{build_waveform_summary, prepare_clip_selection_cancellable};

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

fn invalid(msg: &str) -> HumfolioError {
    HumfolioError::new(ErrorCode::InvalidTransition, msg)
}

impl AppController {
    pub fn start_import_async(&mut self, path: &Path) -> Result<()> {
        let path = path.to_path_buf();
        self.schedule(JobTaskKind::ImportDecode, None, move |control| {
            let decoded =
                humfolio_media::decode_file_to_48k_cancellable(&path, true, &control.cancel)?;
            control.checkpoint(85)?;
            let waveform =
                build_waveform_summary(&decoded.interleaved, usize::from(decoded.channels), 120);
            Ok(Box::new(move |app| {
                app.install_import(&path, decoded, waveform);
                Ok(String::new())
            }))
        })
    }

    pub fn stop_recording_async(&mut self) -> Result<()> {
        self.stop_audio();
        let capture = self
            .recorder
            .take()
            .ok_or_else(|| invalid("no active recording"))?
            .stop_capture();
        self.schedule(JobTaskKind::Capture, None, move |control| {
            let take = capture.normalize_cancellable(&control.cancel)?;
            control.checkpoint(80)?;
            let waveform = build_waveform_summary(&take.pcm_48k, usize::from(take.channels), 120);
            Ok(Box::new(move |app| {
                let interrupted = take.stream_interrupted;
                app.install_recording(take, waveform)?;
                if interrupted {
                    return Err(HumfolioError::new(
                        ErrorCode::DeviceLost,
                        "Microphone disconnected. Review the captured audio.",
                    ));
                }
                Ok(String::new())
            }))
        })
    }

    pub fn start_soundfont_async(&mut self, path: &Path) -> Result<()> {
        let path = path.to_path_buf();
        self.schedule(JobTaskKind::SoundFont, None, move |control| {
            let bank = humfolio_synth::Sf2Bank::from_path(&path)?;
            control.checkpoint(90)?;
            Ok(Box::new(move |app| {
                app.active_sf2_label = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                app.active_sf2 = Some(Arc::new(bank));
                app.stems.clear();
                app.refresh_playback()?;
                Ok(String::new())
            }))
        })
    }

    pub fn start_analyze_async(&mut self, title: Option<&str>) -> Result<()> {
        self.analyze_selection(title, self.analysis_options())
    }

    pub(crate) fn analyze_selection(
        &mut self,
        title: Option<&str>,
        options: QuantizeOptions,
    ) -> Result<()> {
        self.require_idle()?;
        let decoded = self
            .active_decoded
            .clone()
            .ok_or_else(|| HumfolioError::new(ErrorCode::ClipRange, "no input"))?;
        let start = (self.trim_start_sec.max(0.0) * SAMPLE_RATE as f64).round() as u64;
        let end = ((self.trim_end_sec.max(0.0) * SAMPLE_RATE as f64).round() as u64)
            .min(decoded.frame_count);
        let origin = if self.active_source_path.is_some() {
            OriginKind::Imported
        } else {
            OriginKind::Recorded
        };
        let project = self.service.create_project(&new_req(), title)?;
        let pid = project.project_id;
        let clip_id = format!("clip_{}", Uuid::new_v4().simple());
        let staging = self.service.clip_staging(&pid)?;
        let sensitivity = self.transcription_sensitivity;
        let client = self.subprocess_worker.clone();
        self.schedule(JobTaskKind::Analyze, None, move |control| {
            let prep = prepare_clip_selection_cancellable(
                &decoded,
                &pid,
                &clip_id,
                start,
                end,
                origin,
                1,
                &control.cancel,
            )?;
            control.checkpoint(18)?;
            let staged = staging.stage(
                prep.source_clip.clone(),
                &f32_slice_to_bytes(&prep.clip_pcm_48k),
            )?;
            control.checkpoint(30)?;
            let notes = if let Some(mut client) = client {
                let req = WorkerRequest {
                    audio_path: staged.pcm_path().to_owned(),
                    project_id: pid.clone(),
                    clip_id: clip_id.clone(),
                    start_frame: 0,
                    end_frame: prep.source_clip.frame_count,
                };
                client
                    .transcribe_cancellable(
                        &req,
                        Some(prep.source_clip.channels),
                        sensitivity,
                        &control.cancel,
                        Duration::from_secs(180),
                    )?
                    .raw_notes
            } else {
                // Non-UI library embedders (including the Cargo integration-test executable)
                // do not implement the desktop's self-hosted child entry point.
                LocalYinTranscriber
                    .transcribe_with_sensitivity(
                        &prep,
                        &ModelConfig::default(),
                        sensitivity,
                        &control.cancel,
                    )?
                    .raw_notes
            };
            control.checkpoint(85)?;
            let draft = humfolio_infer::quantize_clip(
                &pid,
                &format!("dft_{}", Uuid::new_v4().simple()),
                &clip_id,
                &notes,
                &options,
                &prep,
            )?
            .draft;
            control.checkpoint(95)?;
            Ok(Box::new(move |app| {
                let (_, rev) =
                    app.service
                        .commit_staged_clip(&new_req(), &pid, project.rev, staged)?;
                let job = app.service.submit_analyze(
                    &new_req(),
                    &pid,
                    rev,
                    &clip_id,
                    options.override_bpm,
                    options.override_meter,
                )?;
                let event = app
                    .service
                    .complete_analyze_job(&job.job_id, draft)
                    .inspect_err(|err| {
                        if let Err(e) = app.service.fail_job(&job.job_id, err.code) {
                            app.record_error(&e);
                        }
                    })?;
                if event.state != JobState::Succeeded {
                    return Err(invalid("analysis superseded"));
                }
                app.detach_project();
                app.active_project_id = Some(pid.clone());
                app.active_prepared_clip = Some(Arc::new(prep));
                app.step = StepPage::Edit;
                Ok(pid)
            }))
        })
    }

    /// Explicit blocking adapters for batch callers and tests only.
    pub(crate) fn wait_for_background(&mut self) -> Result<String> {
        while self.has_active_job() {
            if let Some(result) = self.poll_async_job() {
                return result;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Err(invalid("no active job"))
    }
}
