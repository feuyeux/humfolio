#![forbid(unsafe_code)]

//! Humfolio single-source score engraving & production export (`WP-10 / 02 §7.5`):
//! - Staff & PitchRoll SVG rendering
//! - Printable Staff PDF via `svg2pdf`
//! - MusicXML 4.0 (`divisions=480`, `tie` & `tied`) + independent parser
//! - MIDI Type 1 (`480 PPQ`) + independent `midly` parser
//! - `48 kHz / 24-bit / stereo` PCM WAV encoder + header verifier

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_lossless,
    clippy::fn_params_excessive_bools,
    reason = "Score engraving works in bounded non-negative musical ticks and sample indices; visibility flags reflect the SVG rendering contract."
)]

pub mod midi;
pub mod musicxml;
pub mod pdf;
pub mod staff_svg;
pub mod wav;

pub use midi::{export_midi, parse_midi_melody_roundtrip, MidiRoundtrip};
pub use musicxml::{export_musicxml, parse_musicxml_melody_roundtrip};
pub use pdf::{export_staff_pdf, export_staff_pdf_with_fonts};
pub use staff_svg::{
    render_pitch_roll_selection, render_pitch_roll_svg, render_pitch_roll_svg_with_playhead,
    render_staff_at_width, render_staff_svg,
};
pub use wav::{encode_wav_24bit_stereo, inspect_wav_header, WavHeaderInfo};
