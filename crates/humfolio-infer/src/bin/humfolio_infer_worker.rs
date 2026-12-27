#![forbid(unsafe_code)]

//! Isolated OS child worker binary (`02 §8.4 / §9`):
//! reads a bounded JSON request on stdin referencing an on-disk audio file & selection,
//! runs `LocalYinTranscriber`, and writes a bounded JSON response on stdout.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use humfolio_core::{OriginKind, RawNote, SAMPLE_RATE};
use humfolio_infer::{LocalYinTranscriber, ModelConfig, Transcriber};
use humfolio_media::{decode_file_to_48k, prepare_clip_selection};
use serde::{Deserialize, Serialize};

const MAX_IPC_MSG_BYTES: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkerRequest {
    audio_path: PathBuf,
    project_id: String,
    clip_id: String,
    start_frame: u64,
    end_frame: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkerResponse {
    ok: bool,
    error_code: Option<String>,
    error_message: Option<String>,
    raw_notes: Vec<RawNote>,
    trimmed_leading_silence_frames: u64,
}

fn main() {
    let mut buf = Vec::new();
    if io::stdin()
        .take((MAX_IPC_MSG_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .is_err()
        || buf.len() > MAX_IPC_MSG_BYTES
    {
        write_resp(&WorkerResponse {
            ok: false,
            error_code: Some("MODEL_UNAVAILABLE".into()),
            error_message: Some("IPC request exceeded 64 KiB bound".into()),
            raw_notes: vec![],
            trimmed_leading_silence_frames: 0,
        });
        std::process::exit(2);
    }

    let req: WorkerRequest = match serde_json::from_slice(&buf) {
        Ok(r) => r,
        Err(e) => {
            write_resp(&WorkerResponse {
                ok: false,
                error_code: Some("MODEL_UNAVAILABLE".into()),
                error_message: Some(format!("invalid worker request JSON: {e}")),
                raw_notes: vec![],
                trimmed_leading_silence_frames: 0,
            });
            std::process::exit(2);
        }
    };

    let res = (|| -> humfolio_core::Result<(Vec<RawNote>, u64)> {
        let dec = decode_file_to_48k(&req.audio_path, true)?;
        let end_f = req.end_frame.min(dec.frame_count).max(req.start_frame + 5 * SAMPLE_RATE);
        let prep = prepare_clip_selection(
            &dec,
            &req.project_id,
            &req.clip_id,
            req.start_frame,
            end_f.min(dec.frame_count),
            OriginKind::Imported,
            1,
        )?;
        let out = LocalYinTranscriber.transcribe(
            &prep,
            &ModelConfig::default(),
            &AtomicBool::new(false),
        )?;
        Ok((out.raw_notes, prep.trimmed_leading_silence_frames))
    })();

    match res {
        Ok((raw_notes, trimmed)) => {
            write_resp(&WorkerResponse {
                ok: true,
                error_code: None,
                error_message: None,
                raw_notes,
                trimmed_leading_silence_frames: trimmed,
            });
        }
        Err(err) => {
            write_resp(&WorkerResponse {
                ok: false,
                error_code: Some(err.code.as_str().to_string()),
                error_message: Some(err.message),
                raw_notes: vec![],
                trimmed_leading_silence_frames: 0,
            });
            std::process::exit(1);
        }
    }
}

fn write_resp(resp: &WorkerResponse) {
    if let Ok(bytes) = serde_json::to_vec(resp) {
        let _ = io::stdout().write_all(&bytes);
        let _ = io::stdout().flush();
    }
}
