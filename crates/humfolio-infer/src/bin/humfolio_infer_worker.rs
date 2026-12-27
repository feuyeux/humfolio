#![forbid(unsafe_code)]

//! Isolated OS child worker binary (`02 §8.4 / §9`):
//! reads a bounded JSON request on stdin referencing an on-disk audio file & selection,
//! runs `LocalYinTranscriber`, and writes a bounded JSON response on stdout.

use std::io::{self, Read, Write};
use std::sync::atomic::AtomicBool;

use humfolio_core::{OriginKind, RawNote, SAMPLE_RATE};
use humfolio_infer::{
    LocalYinTranscriber, ModelConfig, Transcriber, WorkerRequest, WorkerResponse, MAX_IPC_MSG_BYTES,
};
use humfolio_media::{decode_file_to_48k, prepare_clip_selection};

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
        let end_f = req
            .end_frame
            .min(dec.frame_count)
            .max(req.start_frame + 5 * SAMPLE_RATE);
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
    let bytes = match serde_json::to_vec(resp) {
        Ok(bytes) if bytes.len() <= MAX_IPC_MSG_BYTES => bytes,
        Ok(bytes) => {
            let overflow = WorkerResponse {
                ok: false,
                error_code: Some("MODEL_UNAVAILABLE".into()),
                error_message: Some(format!(
                    "worker response exceeded {MAX_IPC_MSG_BYTES}-byte bound ({} bytes)",
                    bytes.len()
                )),
                raw_notes: vec![],
                trimmed_leading_silence_frames: 0,
            };
            serde_json::to_vec(&overflow).unwrap_or_default()
        }
        Err(error) => {
            eprintln!("failed to serialize worker response: {error}");
            return;
        }
    };
    if let Err(error) = io::stdout()
        .write_all(&bytes)
        .and_then(|()| io::stdout().flush())
    {
        eprintln!("failed to write worker response: {error}");
    }
}
