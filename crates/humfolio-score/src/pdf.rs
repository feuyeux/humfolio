#![forbid(unsafe_code)]

//! PDF export directly from single-source Staff SVG via `svg2pdf` (`02 §7.5 / I-08 / T-U03`).

use std::path::Path;

use humfolio_core::{ChordSlot, ErrorCode, HumfolioError, Melody, Result};
use svg2pdf::usvg;

use crate::staff_svg::render_staff_svg;

/// Render printable Staff PDF bytes using system fonts (or fallback).
pub fn export_staff_pdf(
    melody: &Melody,
    chords: Option<&[ChordSlot]>,
    title: &str,
) -> Result<Vec<u8>> {
    export_staff_pdf_with_fonts(melody, chords, title, None)
}

/// Render printable Staff PDF bytes loading bundled offline fonts from `font_dir` first (`WP-11`).
/// Always uses 5-line Staff regardless of active screen view (`I-08 / T-U03`).
pub fn export_staff_pdf_with_fonts(
    melody: &Melody,
    chords: Option<&[ChordSlot]>,
    title: &str,
    font_dir: Option<&Path>,
) -> Result<Vec<u8>> {
    let svg_str = render_staff_svg(melody, chords, title, 4)?;
    let mut opt = usvg::Options::default();
    if let Some(dir) = font_dir {
        if dir.is_dir() {
            opt.fontdb_mut().load_fonts_dir(dir);
        }
    }
    opt.fontdb_mut().load_system_fonts();
    let tree = usvg::Tree::from_str(&svg_str, &opt).map_err(|e| {
        HumfolioError::new(
            ErrorCode::ExportFailed,
            format!("failed parsing staff SVG for PDF: {e}"),
        )
    })?;
    let pdf = svg2pdf::to_pdf(
        &tree,
        svg2pdf::ConversionOptions::default(),
        svg2pdf::PageOptions::default(),
    )
    .map_err(|e| {
        HumfolioError::new(
            ErrorCode::ExportFailed,
            format!("svg2pdf conversion failed: {e}"),
        )
    })?;
    if !pdf.starts_with(b"%PDF-") {
        return Err(HumfolioError::new(
            ErrorCode::ExportFailed,
            "generated PDF missing %PDF header",
        ));
    }
    Ok(pdf)
}
