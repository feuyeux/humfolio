//! Platform-specific file picking, export path resolution, and fatal dialog helpers.

use std::path::PathBuf;

pub fn show_startup_error(message: &str) {
    #[cfg(not(target_os = "ios"))]
    {
        rfd::MessageDialog::new()
            .set_title("Humfolio could not start")
            .set_description(message)
            .show();
    }
    #[cfg(target_os = "ios")]
    {
        let _ = message;
    }
}

pub fn pick_audio_file() -> Option<PathBuf> {
    #[cfg(not(target_os = "ios"))]
    {
        rfd::FileDialog::new()
            .add_filter("Audio", &["wav", "mp3", "m4a"])
            .pick_file()
    }
    #[cfg(target_os = "ios")]
    {
        pick_latest_document_with_ext(&["wav", "mp3", "m4a"])
    }
}

pub fn pick_sf2_file() -> Option<PathBuf> {
    #[cfg(not(target_os = "ios"))]
    {
        rfd::FileDialog::new()
            .add_filter("SoundFont", &["sf2"])
            .pick_file()
    }
    #[cfg(target_os = "ios")]
    {
        pick_latest_document_with_ext(&["sf2"])
    }
}

pub fn resolve_export_path(default_name: &str, ext: &str) -> Option<PathBuf> {
    #[cfg(not(target_os = "ios"))]
    {
        rfd::FileDialog::new()
            .set_file_name(default_name)
            .add_filter(ext, &[ext])
            .save_file()
    }
    #[cfg(target_os = "ios")]
    {
        let exports_dir = ios_documents_dir()?.join("Exports");
        std::fs::create_dir_all(&exports_dir).ok()?;
        Some(exports_dir.join(default_name).with_extension(ext))
    }
}

#[cfg(target_os = "ios")]
fn ios_documents_dir() -> Option<PathBuf> {
    let docs = std::env::var_os("HOME")
        .map(PathBuf::from)?
        .join("Documents");
    std::fs::create_dir_all(&docs).ok()?;
    Some(docs)
}

#[cfg(target_os = "ios")]
fn pick_latest_document_with_ext(exts: &[&str]) -> Option<PathBuf> {
    let docs = ios_documents_dir()?;
    let entries = std::fs::read_dir(docs).ok()?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let matches_ext = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| exts.iter().any(|allowed| e.eq_ignore_ascii_case(allowed)));
        if !matches_ext {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(prev, _)| mtime > *prev) {
            best = Some((mtime, path));
        }
    }
    best.map(|(_, path)| path)
}
