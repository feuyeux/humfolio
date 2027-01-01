#![forbid(unsafe_code)]

//! Humfolio desktop application library (`WP-08 / WP-09 / WP-10`).

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "Desktop rendering and waveform arithmetic uses bounded non-negative frame counts and validated tempo ranges."
)]

pub mod arrange_ops;
pub mod async_job;
mod background;
pub mod export;
pub mod interactions;
mod playback;
pub mod state;
pub mod workflow;

pub use async_job::JobStatusView;
pub use state::{AppController, DiagnosticSummary, RecordingFeedback, StepPage};

/// Strict WebView navigation allowlist (`02 §9 / I-09`):
/// blocks all remote `http://` / `https://` navigations and external downloads.
pub fn is_allowed_local_webview_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("dioxus://")
        || lower == "about:blank"
        || lower.starts_with("data:")
        || lower.starts_with("blob:")
}
