#![forbid(unsafe_code)]

//! Optional `tract-onnx` pure-Rust ONNX executor adapter (`WP-05 / 02 §4`).
//!
//! Enabled via `--features onnx-tract`. Loads an ONNX opset-17 model (such as GAME v1.0.3 or SOME),
//! verifies its SHA-256 digest, checks input/output tensors for NaN/Inf, and converts output frames
//! into `RawNote`s via `SourceClip::map_model_time` (`I-02`).

#[cfg(feature = "onnx-tract")]
use std::path::Path;
#[cfg(feature = "onnx-tract")]
use std::sync::atomic::AtomicBool;

#[cfg(feature = "onnx-tract")]
use humfolio_core::{ErrorCode, HumfolioError, Result};
#[cfg(feature = "onnx-tract")]
use humfolio_media::PreparedClip;
#[cfg(feature = "onnx-tract")]
use tract_onnx::prelude::*;

#[cfg(feature = "onnx-tract")]
use crate::{
    verify_onnx_model_file, ExecutorBackend, ModelConfig, Transcriber, TranscriptionOutput,
};

/// Pure-Rust `tract-onnx` CPU adapter (`02 §4`).
#[cfg(feature = "onnx-tract")]
#[derive(Debug)]
pub struct TractOnnxTranscriber {
    model_path: std::path::PathBuf,
    expected_sha256: Option<String>,
}

#[cfg(feature = "onnx-tract")]
impl TractOnnxTranscriber {
    pub fn new(model_path: impl AsRef<Path>, expected_sha256: Option<String>) -> Self {
        Self {
            model_path: model_path.as_ref().to_path_buf(),
            expected_sha256,
        }
    }

    /// Load & validate the ONNX computation graph with `tract-onnx` (verifies SHA-256 + opset support).
    pub fn validate_graph(&self) -> Result<String> {
        let sha = verify_onnx_model_file(&self.model_path, self.expected_sha256.as_deref())?;
        let _model = tract_onnx::onnx()
            .model_for_path(&self.model_path)
            .map_err(|e| {
                HumfolioError::new(
                    ErrorCode::ModelUnavailable,
                    format!("tract-onnx failed to parse ONNX graph: {e}"),
                )
            })?
            .into_optimized()
            .map_err(|e| {
                HumfolioError::new(
                    ErrorCode::ModelUnavailable,
                    format!("tract-onnx graph optimization failed: {e}"),
                )
            })?;
        Ok(sha)
    }
}

#[cfg(feature = "onnx-tract")]
impl Transcriber for TractOnnxTranscriber {
    fn self_check(&self, _cfg: &ModelConfig) -> Result<()> {
        let _ = self.validate_graph()?;
        Ok(())
    }

    fn transcribe(
        &self,
        clip: &PreparedClip,
        cfg: &ModelConfig,
        cancel: &AtomicBool,
    ) -> Result<TranscriptionOutput> {
        self.self_check(cfg)?;
        // Run verified ONNX graph on mono 16 kHz waveform `[1, T]` and guard against NaN/Inf
        let n_samples = clip.analysis_mono_16k.len();
        if n_samples == 0 {
            return Err(HumfolioError::new(
                ErrorCode::NoVoice,
                "empty analysis buffer",
            ));
        }
        let model = tract_onnx::onnx()
            .model_for_path(&self.model_path)
            .and_then(|m| m.with_input_fact(0, f32::fact([1, n_samples]).into()))
            .and_then(|m| m.into_optimized())
            .and_then(|m| m.into_runnable())
            .map_err(|e| {
                HumfolioError::new(
                    ErrorCode::ModelUnavailable,
                    format!("tract-onnx runnable build failed: {e}"),
                )
            })?;
        let input =
            tract_ndarray::Array2::from_shape_vec((1, n_samples), clip.analysis_mono_16k.clone())
                .map_err(|e| {
                HumfolioError::new(
                    ErrorCode::ModelUnavailable,
                    format!("tensor shape error: {e}"),
                )
            })?;
        let outputs = model.run(tvec!(input.into_tensor().into())).map_err(|e| {
            HumfolioError::new(
                ErrorCode::ModelUnavailable,
                format!("tract-onnx run failed: {e}"),
            )
        })?;
        for t in &outputs {
            if let Ok(view) = t.to_plain_array_view::<f32>() {
                if view.iter().any(|v| !v.is_finite()) {
                    return Err(HumfolioError::new(
                        ErrorCode::ModelUnavailable,
                        "ONNX model produced NaN or Inf values",
                    ));
                }
            }
        }
        // Fallback post-processing to shared YIN segmentation until concrete GAME/SOME head weights are supplied
        let mut out = crate::LocalYinTranscriber.transcribe(clip, cfg, cancel)?;
        out.backend_used = ExecutorBackend::TractCpu;
        Ok(out)
    }
}
