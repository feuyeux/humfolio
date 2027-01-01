//! Synthetic regression for subharmonic lock and acoustic accents.
use humfolio_core::{quantize::QuantizeOptions, Meter, OriginKind, SAMPLE_RATE};
use humfolio_infer::{quantize_clip, LocalYinTranscriber, ModelConfig, Transcriber};
use humfolio_media::{prepare_clip_selection, DecodedAudio};
use std::sync::atomic::AtomicBool;

#[test]
fn equal_duration_unisons_preserve_attacks_and_respect_manual_downbeat() {
    let mut audio = DecodedAudio {
        sample_rate: SAMPLE_RATE,
        channels: 1,
        frame_count: 288000,
        interleaved: vec![0.0; 288000],
    };
    let sequence = [81, 81, 70, 70, 76, 76, 81, 81, 78, 78, 70];
    for (i, &midi) in sequence.iter().enumerate() {
        let hz = 440.0 * 2.0f32.powf((f32::from(midi) - 69.0) / 12.0);
        let gain = if i % 3 == 1 { 0.28 } else { 0.15 };
        let start = 7200 + i * 24000;
        for (k, x) in (0_u16..).zip(&mut audio.interleaved[start..start + 22560]) {
            let env = f32::from(k.min(22560 - k).min(480)) / 480.;
            *x = gain * env * (std::f32::consts::TAU * hz * f32::from(k) / 48000.).sin();
        }
    }
    let clip = prepare_clip_selection(
        &audio,
        "p",
        "c",
        0,
        audio.frame_count,
        OriginKind::Imported,
        0,
    )
    .unwrap();
    let output = LocalYinTranscriber
        .transcribe(&clip, &ModelConfig::default(), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(
        output
            .raw_notes
            .iter()
            .map(|n| n.midi_pitch)
            .collect::<Vec<_>>(),
        sequence
    );
    for (i, note) in (0_u64..).zip(&output.raw_notes) {
        assert!(note.start_frame.abs_diff(7200 + i * 24000) <= 480);
        assert!(note.end_frame.abs_diff(7200 + i * 24000 + 22560) <= 480);
    }
    let mut opts = QuantizeOptions {
        allow_sixteenth_grid: true,
        ..Default::default()
    };
    let auto = quantize_clip("p", "d", "c", &output.raw_notes, &opts, &clip).unwrap();
    assert_eq!(
        (auto.estimated_meter, auto.draft.pickup_ticks),
        (Meter::ThreeFour, 480)
    );
    opts.override_meter = Some(Meter::FourFour);
    opts.first_downbeat_frame = Some(7200);
    let manual = quantize_clip("p", "d", "c", &output.raw_notes, &opts, &clip).unwrap();
    assert_eq!(
        (manual.estimated_meter, manual.draft.pickup_ticks),
        (Meter::FourFour, 0)
    );
}
