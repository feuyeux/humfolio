use super::*;
use crate::workflow::mono_or_stereo_to_stereo;
use humfolio_audio::{list_output_devices, render_preroll_click_48k};

impl AppController {
    /// Start real microphone capture via CPAL (`01 R01` — permission requested ONLY here).
    pub fn start_recording(&mut self) -> Result<()> {
        self.require_idle()?;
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

    pub(super) fn accept_recording(&mut self, take: RecordedTake) -> Result<f64> {
        let waveform = build_waveform_summary(&take.pcm_48k, usize::from(take.channels), 120);
        self.install_recording(take, waveform)
    }

    pub(crate) fn install_recording(
        &mut self,
        take: RecordedTake,
        waveform: WaveformSummary,
    ) -> Result<f64> {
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
        self.active_waveform = Some(waveform);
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
        self.active_decoded = Some(Arc::new(decoded));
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
}
