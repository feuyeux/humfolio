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

#[test]
fn staff_svg_geometry_has_zero_overlap_and_zero_truncation_across_widths_and_locales() {
    use humfolio_core::{ChordQuality, ChordSlot, ChordSymbol, KeyMode, KeySignature};
    use humfolio_score::render_staff_at_width;
    use quick_xml::events::Event as XmlEvent;
    use quick_xml::Reader;

    #[derive(Clone, Debug)]
    struct Box2d {
        label: String,
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
    }

    impl Box2d {
        fn overlaps(&self, other: &Self, pad: f64) -> bool {
            self.x0 + pad < other.x1
                && other.x0 + pad < self.x1
                && self.y0 + pad < other.y1
                && other.y0 + pad < self.y1
        }
    }

    fn attr_f64(e: &quick_xml::events::BytesStart<'_>, key: &[u8]) -> Option<f64> {
        let raw = e
            .attributes()
            .flatten()
            .find(|a| a.key.as_ref() == key)?
            .value;
        std::str::from_utf8(&raw).ok()?.parse::<f64>().ok()
    }

    fn attr_str(e: &quick_xml::events::BytesStart<'_>, key: &[u8]) -> Option<String> {
        let raw = e
            .attributes()
            .flatten()
            .find(|a| a.key.as_ref() == key)?
            .value;
        std::str::from_utf8(&raw).ok().map(str::to_string)
    }

    fn parse_translate(s: &str) -> Option<(f64, f64)> {
        let inner = s.strip_prefix("translate(")?.strip_suffix(')')?;
        let mut parts = inner.split_whitespace();
        Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
    }

    fn estimate_text_width(text: &str, font_size: f64) -> f64 {
        text.chars()
            .map(|ch| {
                let code = ch as u32;
                if matches!(code, 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E | 0x0300..=0x036F) {
                    0.0
                } else if matches!(
                    code,
                    0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF
                ) {
                    font_size * 0.98
                } else {
                    font_size * 0.56
                }
            })
            .sum()
    }

    fn make_dense_melody(key_sig: KeySignature, base_pitch: u8, id: &str) -> Melody {
        let pattern = [0i8, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 10, 8, 6, 3];
        let mut notes = Vec::new();
        let mut cursor = 0u64;
        // Bar 1: dense 16th-note chromatic run; Bar 2: dotted + rest + cross-bar tie
        for (i, &semi) in pattern.iter().enumerate() {
            let pitch =
                u8::try_from((i16::from(base_pitch) + i16::from(semi)).clamp(36, 92)).unwrap();
            notes.push(note(&format!("{id}_r{i}"), pitch, cursor, 120));
            cursor += 120;
        }
        // Rest 240, dotted quarter 720, rest 240, cross-bar tied note 1200 (starts 3120, ends 4320)
        cursor += 240;
        notes.push(note(&format!("{id}_d1"), base_pitch + 2, cursor, 720));
        cursor += 720 + 240;
        notes.push(note(&format!("{id}_tie"), base_pitch + 5, cursor, 1200));
        cursor += 1200;
        // Remaining beats to fill 4 full bars with chromatic changes
        for k in 0..8 {
            let pitch = base_pitch + if k % 2 == 0 { 1 } else { 6 };
            notes.push(note(&format!("{id}_tail{k}"), pitch, cursor, 480));
            cursor += 480;
        }
        let draft = Draft {
            draft_id: format!("d_{id}"),
            project_id: "p_svg".into(),
            draft_rev: 1,
            base_melody_id: None,
            clip_id: "c_svg".into(),
            meter: Meter::FourFour,
            bpm: 120,
            key_sig,
            pickup_ticks: 0,
            has_beat_grid: true,
            notes,
            manual_edit_ids: Vec::new(),
        };
        Melody::lock_from_draft(&draft, format!("m_{id}"), 1, 100).unwrap()
    }

    fn verify_svg(svg: &str, case_label: &str) {
        assert!(
            !svg.contains("NaN") && !svg.contains("inf"),
            "{case_label}: non-finite SVG"
        );
        let mut reader = Reader::from_str(svg);
        reader.config_mut().trim_text(false);
        let mut buf = Vec::new();
        let (mut vb_w, mut vb_h) = (0.0f64, 0.0f64);
        let mut texts: Vec<Box2d> = Vec::new();
        let mut chords: Vec<Box2d> = Vec::new();
        let mut symbols: Vec<Box2d> = Vec::new();
        let mut accidentals: Vec<Box2d> = Vec::new();
        let mut clefs: Vec<Box2d> = Vec::new();
        let mut staff_ys: Vec<f64> = Vec::new();

        let mut in_text = false;
        let mut text_x = 0.0f64;
        let mut text_y = 0.0f64;
        let mut text_size = 12.0f64;
        let mut text_anchor = String::new();
        let mut text_fill = String::new();
        let mut text_content = String::new();
        let mut in_tspan = false;

        loop {
            let event = reader.read_event_into(&mut buf);
            assert!(event.is_ok(), "{case_label}: XML parse failure: {event:?}");
            match event {
                Ok(XmlEvent::Start(e)) => {
                    let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                    match name.as_str() {
                        "svg" => {
                            let vb = attr_str(&e, b"viewBox").unwrap();
                            let vals: Vec<f64> = vb
                                .split_whitespace()
                                .map(|s| s.parse::<f64>().unwrap())
                                .collect();
                            vb_w = vals[2];
                            vb_h = vals[3];
                            assert!(
                                vb_w > 0.0 && vb_h > 0.0 && vb_w.is_finite() && vb_h.is_finite()
                            );
                        }
                        "text" => {
                            in_text = true;
                            text_x = attr_f64(&e, b"x").unwrap_or(0.0);
                            text_y = attr_f64(&e, b"y").unwrap_or(0.0);
                            text_size = attr_f64(&e, b"font-size").unwrap_or(12.0);
                            text_anchor = attr_str(&e, b"text-anchor").unwrap_or_default();
                            text_fill = attr_str(&e, b"fill").unwrap_or_default();
                            text_content.clear();
                        }
                        "tspan" => in_tspan = true,
                        _ => {}
                    }
                }
                Ok(XmlEvent::Text(t)) if in_text && !in_tspan => {
                    if let Ok(decoded) = t.decode() {
                        if let Ok(unesc) = quick_xml::escape::unescape(&decoded) {
                            text_content.push_str(&unesc);
                        }
                    }
                }
                Ok(XmlEvent::End(e)) => {
                    let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                    if name == "tspan" {
                        in_tspan = false;
                    } else if name == "text" && in_text {
                        in_text = false;
                        let w = estimate_text_width(&text_content, text_size);
                        let x0 = if text_anchor == "middle" {
                            text_x - w * 0.5
                        } else {
                            text_x
                        };
                        let b = Box2d {
                            label: format!("text({text_content:?})"),
                            x0,
                            y0: text_y - text_size * 0.85,
                            x1: x0 + w,
                            y1: text_y + text_size * 0.25,
                        };
                        // Skip meter numerator box check against staff lines (it sits intentionally on the staff)
                        let is_meter = text_size == 17.0;
                        assert!(
                            b.x0 >= -1.0
                                && b.x1 <= vb_w + 1.0
                                && b.y0 >= -1.0
                                && b.y1 <= vb_h + 1.0,
                            "{case_label}: text out of bounds {b:?} for viewBox ({vb_w}, {vb_h})"
                        );
                        if text_fill == "#247265" {
                            chords.push(b);
                        } else if !is_meter {
                            texts.push(b);
                        }
                    }
                }
                Ok(XmlEvent::Empty(e)) => {
                    let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                    match name.as_str() {
                        "ellipse" => {
                            let cx = attr_f64(&e, b"cx").unwrap();
                            let cy = attr_f64(&e, b"cy").unwrap();
                            let rx = attr_f64(&e, b"rx").unwrap();
                            let ry = attr_f64(&e, b"ry").unwrap();
                            let id = attr_str(&e, b"data-event-id").unwrap_or_default();
                            let b = Box2d {
                                label: format!("note({id})"),
                                x0: cx - rx,
                                y0: cy - ry,
                                x1: cx + rx,
                                y1: cy + ry,
                            };
                            assert!(
                                b.x0 >= 0.0 && b.x1 <= vb_w && b.y0 >= 0.0 && b.y1 <= vb_h,
                                "{case_label}: note out of bounds {b:?}"
                            );
                            symbols.push(b);
                        }
                        "circle" if attr_str(&e, b"data-dot").is_some() => {
                            let cx = attr_f64(&e, b"cx").unwrap();
                            let cy = attr_f64(&e, b"cy").unwrap();
                            let r = attr_f64(&e, b"r").unwrap();
                            let b = Box2d {
                                label: "dot".into(),
                                x0: cx - r,
                                y0: cy - r,
                                x1: cx + r,
                                y1: cy + r,
                            };
                            assert!(
                                b.x0 >= 0.0 && b.x1 <= vb_w && b.y0 >= 0.0 && b.y1 <= vb_h,
                                "{case_label}: dot out of bounds {b:?}"
                            );
                        }
                        "path" => {
                            if attr_str(&e, b"data-rest").is_some() {
                                let (x, y) =
                                    parse_translate(&attr_str(&e, b"transform").unwrap()).unwrap();
                                let b = Box2d {
                                    label: "rest".into(),
                                    x0: x - 5.0,
                                    y0: y - 12.0,
                                    x1: x + 5.0,
                                    y1: y + 11.0,
                                };
                                assert!(
                                    b.x0 >= 0.0 && b.x1 <= vb_w && b.y0 >= 0.0 && b.y1 <= vb_h,
                                    "{case_label}: rest out of bounds {b:?}"
                                );
                                symbols.push(b);
                            } else if attr_str(&e, b"data-alter").is_some() {
                                let (x, y) =
                                    parse_translate(&attr_str(&e, b"transform").unwrap()).unwrap();
                                let b = Box2d {
                                    label: "alter".into(),
                                    x0: x - 4.0,
                                    y0: y - 12.0,
                                    x1: x + 4.0,
                                    y1: y + 10.0,
                                };
                                assert!(
                                    b.x0 >= 0.0 && b.x1 <= vb_w && b.y0 >= 0.0 && b.y1 <= vb_h,
                                    "{case_label}: accidental out of bounds {b:?}"
                                );
                                accidentals.push(b);
                            } else if let Some(kind) = attr_str(&e, b"data-clef") {
                                let (x, y) =
                                    parse_translate(&attr_str(&e, b"transform").unwrap()).unwrap();
                                let b = if kind == "bass" {
                                    Box2d {
                                        label: "clef(bass)".into(),
                                        x0: x,
                                        y0: y,
                                        x1: x + 25.0,
                                        y1: y + 32.0,
                                    }
                                } else {
                                    Box2d {
                                        label: "clef(treble)".into(),
                                        x0: x,
                                        y0: y - 16.0,
                                        x1: x + 26.0,
                                        y1: y + 53.0,
                                    }
                                };
                                assert!(
                                    b.x0 >= 0.0 && b.x1 <= vb_w && b.y0 >= 0.0 && b.y1 <= vb_h,
                                    "{case_label}: clef out of bounds {b:?}"
                                );
                                clefs.push(b);
                            } else if attr_str(&e, b"stroke-width").as_deref() == Some(".9") {
                                if let Some(d) = attr_str(&e, b"d") {
                                    if let Some(rest) = d.strip_prefix("M30 ") {
                                        if let Some(y_str) = rest.split('H').next() {
                                            if let Ok(y) = y_str.parse::<f64>() {
                                                staff_ys.push(y);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Ok(XmlEvent::Eof) => break,
                _ => {}
            }
            buf.clear();
        }

        // Check header text overlaps
        for i in 0..texts.len() {
            for j in (i + 1)..texts.len() {
                assert!(
                    !texts[i].overlaps(&texts[j], 0.5),
                    "{case_label}: text overlap {} ({:?}) vs {} ({:?})",
                    texts[i].label,
                    texts[i],
                    texts[j].label,
                    texts[j]
                );
            }
            for sy in &staff_ys {
                assert!(
                    texts[i].y1 <= *sy || texts[i].y0 >= *sy + 1.0,
                    "{case_label}: text {:?} crosses staff line y={sy}",
                    texts[i]
                );
            }
        }
        // Check chord label overlaps against other chords, headers, and staff lines
        for i in 0..chords.len() {
            for j in (i + 1)..chords.len() {
                assert!(
                    !chords[i].overlaps(&chords[j], 0.5),
                    "{case_label}: chord overlap {:?} vs {:?}",
                    chords[i],
                    chords[j]
                );
            }
            for t in &texts {
                assert!(
                    !chords[i].overlaps(t, 0.5),
                    "{case_label}: chord {:?} overlaps text {:?}",
                    chords[i],
                    t
                );
            }
            for sy in &staff_ys {
                assert!(
                    chords[i].y1 <= *sy || chords[i].y0 >= *sy + 1.0,
                    "{case_label}: chord {} ({:?}) crosses staff line y={sy}",
                    chords[i].label,
                    chords[i]
                );
            }
        }
        // Check noteheads/rests do not overlap each other or accidentals/clefs
        for i in 0..symbols.len() {
            for j in (i + 1)..symbols.len() {
                assert!(
                    !symbols[i].overlaps(&symbols[j], 0.5),
                    "{case_label}: symbol overlap {:?} vs {:?}",
                    symbols[i],
                    symbols[j]
                );
            }
            for a in &accidentals {
                assert!(
                    !symbols[i].overlaps(a, 0.5),
                    "{case_label}: symbol {:?} overlaps accidental {:?}",
                    symbols[i],
                    a
                );
            }
            for c in &clefs {
                assert!(
                    !symbols[i].overlaps(c, 0.5),
                    "{case_label}: symbol {:?} overlaps clef {:?}",
                    symbols[i],
                    c
                );
            }
        }
    }

    let b_major = KeySignature::new(11, KeyMode::Major, 5);
    let db_major = KeySignature::new(1, KeyMode::Major, -5);
    let ab_major = KeySignature::new(8, KeyMode::Major, -4);
    let melodies = [
        ("treble_bmaj", make_dense_melody(b_major, 60, "bm")),
        ("treble_dbmaj", make_dense_melody(db_major, 64, "db")),
        ("bass_abmaj", make_dense_melody(ab_major, 36, "ab")),
    ];
    let dual_chords = vec![
        ChordSlot {
            bar_index: 1,
            onset_tick: 0,
            duration_tick: 960,
            chord: ChordSymbol::new(6, ChordQuality::Minor7),
            alternative: None,
            fixed: false,
        },
        ChordSlot {
            bar_index: 1,
            onset_tick: 960,
            duration_tick: 960,
            chord: ChordSymbol::new(11, ChordQuality::Dominant7),
            alternative: None,
            fixed: false,
        },
        ChordSlot {
            bar_index: 2,
            onset_tick: 1920,
            duration_tick: 960,
            chord: ChordSymbol::new(1, ChordQuality::Major7),
            alternative: None,
            fixed: false,
        },
        ChordSlot {
            bar_index: 2,
            onset_tick: 2880,
            duration_tick: 960,
            chord: ChordSymbol::new(8, ChordQuality::Dominant7),
            alternative: None,
            fixed: false,
        },
    ];
    let titles = [
        ("zh", "微风穿过安静的山谷与古老松林后的暮色晚歌"),
        (
            "en",
            "A Quiet Evening Melody Across the Winding Valley Trail",
        ),
        (
            "es",
            "Una Melodía Serena Bajo la Lluvia de Otoño en el Valle",
        ),
        ("ja", "静かな夕暮れの谷を渡るやわらかな風の歌と灯り"),
        ("ko", "조용한 저녁 골짜기를 지나가는 따뜻한 바람의 노래"),
        (
            "id",
            "Senandung Senja Pelan di Sepanjang Lembah Hijau Sunyi",
        ),
        ("th", "ท่วงทำนองยามเย็นอันแสนอบอุ่นที่ลอยผ่านหุบเขาเงียบสงบ"),
    ];
    for &(mname, ref mel) in &melodies {
        for width in [320usize, 480, 820, 1280] {
            for &(loc, title) in &titles {
                let svg = render_staff_at_width(mel, Some(&dual_chords), title, 2, width).unwrap();
                verify_svg(&svg, &format!("{mname} w={width} loc={loc}"));
            }
        }
    }
}

#[test]
fn extended_chord_qualities_export_musicxml_and_roundtrip() {
    use humfolio_core::{ChordQuality, ChordSlot, ChordSymbol};

    let notes: Vec<ScoreNote> = [60u8, 62, 64, 65, 67]
        .into_iter()
        .enumerate()
        .map(|(i, p)| ScoreNote {
            event_id: format!("ext_{i}"),
            pitch: p,
            onset_tick: (i as u64) * 1920,
            duration_tick: 1920,
            source_event_ids: vec![format!("r_{i}")],
            source_frame_range: None,
            spelling_override: None,
            confirmed_doubt: false,
            doubt_reasons: Vec::new(),
        })
        .collect();
    let draft = Draft {
        draft_id: "d_ext".into(),
        project_id: "p_ext".into(),
        draft_rev: 1,
        base_melody_id: None,
        clip_id: "c_ext".into(),
        meter: Meter::FourFour,
        bpm: 96,
        key_sig: KeySignature::C_MAJOR,
        pickup_ticks: 0,
        has_beat_grid: true,
        notes,
        manual_edit_ids: Vec::new(),
    };
    let mel = Melody::lock_from_draft(&draft, "m_ext".into(), 1, 100).unwrap();
    let qualities = [
        (0u8, ChordQuality::Add9),
        (5, ChordQuality::Sixth),
        (0, ChordQuality::Major9),
        (2, ChordQuality::Minor9),
        (11, ChordQuality::HalfDim7),
    ];
    let chords: Vec<ChordSlot> = qualities
        .into_iter()
        .enumerate()
        .map(|(i, (pc, q))| ChordSlot {
            bar_index: (i + 1) as u32,
            onset_tick: (i as u64) * 1920,
            duration_tick: 1920,
            chord: ChordSymbol::new(pc, q),
            alternative: None,
            fixed: false,
        })
        .collect();

    let xml = export_musicxml(&mel, Some(&chords), "Extended Harmony").unwrap();
    assert!(xml.contains("<kind>major</kind><degree><degree-value>9</degree-value><degree-type>add</degree-type></degree>"));
    assert!(xml.contains("<kind>major-sixth</kind>"));
    assert!(xml.contains("<kind>major-ninth</kind>"));
    assert!(xml.contains("<kind>minor-ninth</kind>"));
    assert!(xml.contains("<kind>half-diminished</kind>"));

    let rt = parse_musicxml_melody_roundtrip(&xml).unwrap();
    mel.verify_external_roundtrip(&rt).unwrap();
}
