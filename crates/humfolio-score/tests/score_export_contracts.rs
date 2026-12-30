#![forbid(unsafe_code)]

//! WP-10 DoD contract tests (`T-S03`, `T-U03`, `A05`, and full cross-bar `T-C01` MusicXML + MIDI round-trip).

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_lossless,
    clippy::unwrap_used,
    reason = "Score export fixtures use bounded non-negative ticks/sample counts and unwrap verified local fixtures."
)]

use humfolio_core::arrange::{generate_arrangement, ArrangeParams};
use humfolio_core::{
    BeatAnchor, BeatMap, Draft, KeySignature, Melody, Meter, PlaybackMode, ScoreNote, Style,
    SAMPLE_RATE, TICKS_PER_QUARTER,
};
use humfolio_score::{
    encode_wav_24bit_stereo, export_midi, export_musicxml, export_staff_pdf, inspect_wav_header,
    parse_midi_melody_roundtrip, parse_musicxml_melody_roundtrip, render_staff_svg,
};
use humfolio_synth::{render_arrangement_offline, MixBusMode};

fn note(id: &str, pitch: u8, onset: u64, dur: u64) -> ScoreNote {
    ScoreNote {
        event_id: id.into(),
        pitch,
        onset_tick: onset,
        duration_tick: dur,
        source_event_ids: vec![format!("raw_{id}")],
        source_frame_range: None,
        spelling_override: None,
        confirmed_doubt: false,
        doubt_reasons: Vec::new(),
    }
}

fn sample_export_melody() -> Melody {
    // Includes rest, repeated same-pitch notes (n2 & n3), and 4/4 cross-bar tie (n4: 1680 + 720 -> 240 + 480)
    // Plus the 6th-note cross-end assertion (`03 §6`): onset=2400, dur=480, pitch=67!
    let draft = Draft {
        draft_id: "d1".into(),
        project_id: "p1".into(),
        draft_rev: 1,
        base_melody_id: None,
        clip_id: "c1".into(),
        meter: Meter::FourFour,
        bpm: 96,
        key_sig: KeySignature::C_MAJOR,
        pickup_ticks: 0,
        has_beat_grid: true,
        notes: vec![
            note("n1", 60, 0, 480),
            note("n2", 64, 960, 240),
            note("n3", 64, 1200, 240),
            note("n4", 67, 1680, 720), // crosses barline 1920 -> tied!
            note("n5", 67, 2400, 480), // cross-end assertion tick 2400, dur 480, pitch 67
            note("n6", 69, 2880, 480),
            note("n7", 67, 3360, 480),
        ],
        manual_edit_ids: Vec::new(),
    };
    Melody::lock_from_draft(&draft, "m1".into(), 1, 1000).unwrap()
}

/// T-S03 & A05: Export PDF, MusicXML 4.0, MIDI Type 1 (480 PPQ), 48 kHz/24-bit/stereo Backing WAV & FollowVocal Mix WAV,
/// and independently parse back every artifact to prove exact melody conservation (`I-01 / I-05`).
#[test]
fn t_s03_full_format_export_and_independent_roundtrip() {
    let mel = sample_export_melody();
    let arr = generate_arrangement(
        &mel,
        &ArrangeParams {
            arrangement_id: "a1".into(),
            style: Style::LightPop,
            seed: 41,
            fixed_bars: vec![],
            target_bars: vec![],
            parent: None,
            created_at: 100,
        },
    )
    .unwrap();

    // 1. MusicXML 4.0 export + independent quick-xml round-trip
    let xml = export_musicxml(&mel, Some(&arr.chords), "微风来信 · A Little Breeze").unwrap();
    assert!(xml.contains("<divisions>480</divisions>"));
    assert!(xml.contains(r#"<tie type="start"/>"#));
    assert!(xml.contains(r#"<tie type="stop"/>"#));
    assert!(xml.contains(r#"<tied type="start"/>"#));
    assert!(xml.contains(r#"<tied type="stop"/>"#));
    assert!(xml.contains("<rest/>"));
    assert!(xml.contains("<harmony>"));
    let xml_roundtrip = parse_musicxml_melody_roundtrip(&xml).unwrap();
    mel.verify_external_roundtrip(&xml_roundtrip).unwrap();

    // 2. MIDI Type 1 (480 PPQ) export + independent midly round-trip
    let midi_bytes = export_midi(&mel, Some(&arr), "A Little Breeze").unwrap();
    let rt = parse_midi_melody_roundtrip(&midi_bytes).unwrap();
    assert_eq!(rt.ppq, TICKS_PER_QUARTER as u16);
    assert_eq!(rt.track_count, 5); // 1 meta + 1 melody + 3 backing (Keyboard, Bass, Drums)
    mel.verify_external_roundtrip(&rt.melody_notes).unwrap();

    // 3. Pure Backing WAV: 48 kHz / 24-bit / stereo
    let backing_pcm = render_arrangement_offline(
        &mel,
        &arr,
        PlaybackMode::SteadyTempo,
        MixBusMode::PureBacking,
        None,
        None,
        1,
        None,
        None,
    )
    .unwrap();
    let backing_wav = encode_wav_24bit_stereo(&backing_pcm).unwrap();
    let hdr = inspect_wav_header(&backing_wav).unwrap();
    assert_eq!(hdr.audio_format, 1);
    assert_eq!(hdr.channels, 2);
    assert_eq!(hdr.sample_rate, SAMPLE_RATE as u32);
    assert_eq!(hdr.bits_per_sample, 24);
    assert_eq!(hdr.frame_count, backing_pcm.frame_count);

    // 4. FollowVocal Mix WAV with reliable BeatMap
    let bm = BeatMap::new(
        "bm1".into(),
        "p1".into(),
        mel.melody_id().into(),
        vec![
            BeatAnchor { tick: 0, frame: 0 },
            BeatAnchor {
                tick: 3840,
                frame: 240_000,
            },
        ],
        Some(18.0),
        100,
    )
    .unwrap();
    let vocal_pcm: Vec<f32> = (0..240_000)
        .map(|i| 0.2 * (std::f64::consts::TAU * 330.0 * i as f64 / SAMPLE_RATE as f64).sin() as f32)
        .collect();
    let mix_pcm = render_arrangement_offline(
        &mel,
        &arr,
        PlaybackMode::FollowVocal,
        MixBusMode::VocalMix,
        Some(&bm),
        Some(&vocal_pcm),
        1,
        None,
        None,
    )
    .unwrap();
    let mix_wav = encode_wav_24bit_stereo(&mix_pcm).unwrap();
    let mix_hdr = inspect_wav_header(&mix_wav).unwrap();
    assert_eq!(mix_hdr.sample_rate, 48_000);
    assert_eq!(mix_hdr.bits_per_sample, 24);
    assert_eq!(mix_hdr.channels, 2);

    // 5. Printable Staff PDF via svg2pdf
    let pdf_bytes = export_staff_pdf(&mel, Some(&arr.chords), "A Little Breeze").unwrap();
    assert!(pdf_bytes.starts_with(b"%PDF-"));
    assert!(pdf_bytes.len() > 500);
}

/// T-U03: Printing / PDF ALWAYS outputs 5-line Staff SVG (with ties & zero PitchRoll/editor chrome) (`I-08`).
#[test]
fn t_u03_print_and_pdf_always_render_staff() {
    let mel = sample_export_melody();
    let staff_svg = render_staff_svg(&mel, None, "สายลมเบา ๆ · そよ風の便り", 4).unwrap();
    assert!(staff_svg.contains(r#"data-view="staff""#));
    assert!(staff_svg.contains(r#"data-tie="start""#));
    assert!(staff_svg.contains(r#"data-tie="stop""#));
    assert!(!staff_svg.contains(r#"data-view="pitch_roll""#));
    assert!(!staff_svg.contains("<button"));

    let pdf = export_staff_pdf(&mel, None, "สายลมเบา ๆ · そよ風の便り").unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
}

#[test]
fn staff_middle_c_is_on_the_first_ledger_line_and_e4_on_the_bottom_line() {
    let svg = render_staff_svg(&sample_export_melody(), None, "Staff positions", 4).unwrap();
    let note_y = |id: &str| {
        svg.lines()
            .find(|line| {
                line.contains("<ellipse ") && line.contains(&format!("data-event-id=\"{id}\""))
            })
            .unwrap()
            .split("cy=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap()
    };
    // The first system starts at y=118 with 9 px between adjacent lines.
    assert_eq!(note_y("n1"), "163.0");
    assert_eq!(note_y("n2"), "154.0");
}
