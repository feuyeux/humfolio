#![forbid(unsafe_code)]

//! WP-07 tests for CPAL device listing, A/B compare buffer construction, and player/recorder APIs.

#![expect(
    clippy::cast_possible_truncation,
    reason = "Audio test buffer sizes are bounded by the 48 kHz sample rate on the supported test targets."
)]

use humfolio_audio::{list_output_devices, AudioPlayer};
use humfolio_core::SAMPLE_RATE;

#[test]
fn ab_compare_buffer_exact_220ms_gap_and_device_enum() {
    // Vocal mono 1.0 s + 220 ms gap + Piano stereo 1.0 s
    let vocal = vec![0.25f32; SAMPLE_RATE as usize];
    let piano = vec![-0.25f32; (SAMPLE_RATE as usize) * 2];
    let combined = AudioPlayer::build_ab_compare_buffer_48k(&vocal, 1, &piano, 220);

    let expected_frames =
        SAMPLE_RATE as usize + (SAMPLE_RATE as usize * 220 / 1000) + SAMPLE_RATE as usize;
    assert_eq!(combined.len(), expected_frames * 2);

    // Check vocal start
    assert!((combined[0] - 0.25).abs() < 1e-6);
    assert!((combined[1] - 0.25).abs() < 1e-6);
    // Check silence in the middle of the 220 ms gap
    let gap_mid_frame = SAMPLE_RATE as usize + (SAMPLE_RATE as usize * 110 / 1000);
    assert_eq!(combined[gap_mid_frame * 2], 0.0);
    assert_eq!(combined[gap_mid_frame * 2 + 1], 0.0);
    // Check piano segment at end
    let piano_start_frame = SAMPLE_RATE as usize + (SAMPLE_RATE as usize * 220 / 1000);
    assert!((combined[piano_start_frame * 2] + 0.25).abs() < 1e-6);

    // Output device enumeration must never panic (even on headless hosts)
    let _ = list_output_devices();
}
