#![forbid(unsafe_code)]

//! MusicXML 4.0 export (`divisions = 480`, `tie` + `tied`, optional `<harmony>`)
//! and independent `quick-xml` round-trip parser (`02 §7.5 / T-C01 / T-S03`).

use std::fmt::Write as _;

use humfolio_core::{
    build_measure_layout, ChordQuality, ChordSlot, ErrorCode, HumfolioError, MeasureItem, Melody,
    Result, TICKS_PER_QUARTER,
};
use quick_xml::events::Event as XmlEvent;
use quick_xml::Reader;

/// Export `Melody` + optional chords as MusicXML 4.0 (`divisions = 480`, `tie` & `tied`).
pub fn export_musicxml(
    melody: &Melody,
    chords: Option<&[ChordSlot]>,
    title: &str,
) -> Result<String> {
    let layout = build_measure_layout(melody.notes(), melody.meter(), melody.pickup_ticks())?;
    let prefer_flats = melody.key_sig().fifths < 0;

    let mut xml = String::with_capacity(4096);
    xml.push_str(r#"<?xml version="1.0" encoding="UTF-8"?>"#);
    xml.push('\n');
    xml.push_str(r#"<score-partwise version="4.0">"#);
    let _ = write!(
        xml,
        "\n  <work><work-title>{}</work-title></work>\n",
        xml_escape(title)
    );
    xml.push_str(
        "  <part-list><score-part id=\"P1\"><part-name>Melody</part-name></score-part></part-list>\n",
    );
    xml.push_str("  <part id=\"P1\">\n");

    for (idx, (bar_no, items)) in layout.iter().enumerate() {
        if *bar_no == 0 {
            xml.push_str("    <measure number=\"0\" implicit=\"yes\">\n");
        } else {
            let _ = writeln!(xml, "    <measure number=\"{bar_no}\">");
        }

        if idx == 0 {
            let (sign, line) = if crate::staff_svg::bass_clef(melody) {
                ("F", 4)
            } else {
                ("G", 2)
            };
            let _ = writeln!(
                xml,
                "      <attributes><divisions>{TICKS_PER_QUARTER}</divisions><key><fifths>{}</fifths></key><time><beats>{}</beats><beat-type>{}</beat-type></time><clef><sign>{sign}</sign><line>{line}</line></clef></attributes>",
                melody.key_sig().fifths,
                melody.meter().beats_per_bar(),
                melody.meter().beat_unit()
            );
            let _ = writeln!(
                xml,
                "      <direction placement=\"above\"><sound tempo=\"{}\"/></direction>",
                melody.bpm()
            );
        }

        if let Some(ch_list) = chords {
            for slot in ch_list.iter().filter(|c| c.bar_index == *bar_no) {
                let start = if *bar_no == 0 {
                    0
                } else {
                    melody.pickup_ticks() + u64::from(*bar_no - 1) * melody.meter().bar_ticks()
                };
                let offset = slot.onset_tick.saturating_sub(start);
                let (step, alter) = pc_to_step_alter(slot.chord.root_pc, prefer_flats);
                let (kind, degree_xml) = match slot.chord.quality {
                    ChordQuality::Major => ("major", ""),
                    ChordQuality::Minor => ("minor", ""),
                    ChordQuality::Diminished => ("diminished", ""),
                    ChordQuality::Sus2 => ("suspended-second", ""),
                    ChordQuality::Sus4 => ("suspended-fourth", ""),
                    ChordQuality::Add9 => (
                        "major",
                        "<degree><degree-value>9</degree-value><degree-type>add</degree-type></degree>",
                    ),
                    ChordQuality::Sixth => ("major-sixth", ""),
                    ChordQuality::Major7 => ("major-seventh", ""),
                    ChordQuality::Minor7 => ("minor-seventh", ""),
                    ChordQuality::Dominant7 => ("dominant", ""),
                    ChordQuality::HalfDim7 => ("half-diminished", ""),
                    ChordQuality::Major9 => ("major-ninth", ""),
                    ChordQuality::Minor9 => ("minor-ninth", ""),
                };
                let alter_xml = if alter != 0 {
                    format!("<root-alter>{alter}</root-alter>")
                } else {
                    String::new()
                };
                let _ = writeln!(
                    xml,
                    "      <harmony><root><root-step>{step}</root-step>{alter_xml}</root><kind>{kind}</kind>{degree_xml}<offset>{offset}</offset></harmony>"
                );
            }
        }

        for item in items {
            match item {
                MeasureItem::Note(frag) => {
                    let (step, alter) = pc_to_step_alter(frag.pitch % 12, prefer_flats);
                    let octave = (frag.pitch as i32 / 12) - 1;
                    let alter_xml = if alter != 0 {
                        format!("<alter>{alter}</alter>")
                    } else {
                        String::new()
                    };
                    let mut tie_xml = String::new();
                    let mut tied_xml = String::new();
                    if frag.tie_stop {
                        tie_xml.push_str("<tie type=\"stop\"/>");
                        tied_xml.push_str("<tied type=\"stop\"/>");
                    }
                    if frag.tie_start {
                        tie_xml.push_str("<tie type=\"start\"/>");
                        tied_xml.push_str("<tied type=\"start\"/>");
                    }
                    let notations = if tied_xml.is_empty() {
                        String::new()
                    } else {
                        format!("<notations>{tied_xml}</notations>")
                    };
                    let _ = writeln!(
                        xml,
                        "      <note><pitch><step>{step}</step>{alter_xml}<octave>{octave}</octave></pitch><duration>{}</duration>{tie_xml}<voice>1</voice>{notations}</note>",
                        frag.duration_tick
                    );
                }
                MeasureItem::Rest { duration_tick, .. } => {
                    let _ = writeln!(
                        xml,
                        "      <note><rest/><duration>{duration_tick}</duration><voice>1</voice></note>"
                    );
                }
            }
        }
        xml.push_str("    </measure>\n");
    }

    xml.push_str("  </part>\n</score-partwise>\n");
    Ok(xml)
}

/// Independent `quick-xml` MusicXML reader returning merged sounding `(pitch, onset_tick, duration_tick)` (`T-C01 / T-S03`).
pub fn parse_musicxml_melody_roundtrip(xml: &str) -> Result<Vec<(u8, u64, u64)>> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut buf = Vec::new();
    let mut divisions = TICKS_PER_QUARTER;
    let mut cursor_tick: u64 = 0;

    let mut in_note = false;
    let mut cur_tag = String::new();
    let mut is_rest = false;
    let mut step = String::new();
    let mut alter: i32 = 0;
    let mut octave: i32 = 4;
    let mut duration_raw: u64 = 0;
    let mut tie_start = false;
    let mut tie_stop = false;

    // (pitch, onset_tick, duration_tick, open_tie)
    let mut notes: Vec<(u8, u64, u64, bool)> = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(XmlEvent::Start(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                cur_tag = name.clone();
                if name == "note" {
                    in_note = true;
                    is_rest = false;
                    step.clear();
                    alter = 0;
                    octave = 4;
                    duration_raw = 0;
                    tie_start = false;
                    tie_stop = false;
                } else if in_note && name == "tie" {
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == b"type" {
                            let val = String::from_utf8_lossy(&attr.value);
                            if val == "start" {
                                tie_start = true;
                            } else if val == "stop" {
                                tie_stop = true;
                            }
                        }
                    }
                }
            }
            Ok(XmlEvent::Empty(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if in_note && name == "rest" {
                    is_rest = true;
                } else if in_note && name == "tie" {
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == b"type" {
                            let val = String::from_utf8_lossy(&attr.value);
                            if val == "start" {
                                tie_start = true;
                            } else if val == "stop" {
                                tie_stop = true;
                            }
                        }
                    }
                }
            }
            Ok(XmlEvent::Text(t)) => {
                let text = match t.decode() {
                    Ok(decoded) => quick_xml::escape::unescape(&decoded)
                        .map(|value| value.into_owned())
                        .unwrap_or_default(),
                    Err(_) => String::new(),
                };
                if cur_tag == "divisions" {
                    if let Ok(d) = text.parse::<u64>() {
                        divisions = d.max(1);
                    }
                } else if in_note {
                    match cur_tag.as_str() {
                        "step" => step = text,
                        "alter" => alter = text.parse().unwrap_or(0),
                        "octave" => octave = text.parse().unwrap_or(4),
                        "duration" => duration_raw = text.parse().unwrap_or(0),
                        _ => {}
                    }
                }
            }
            Ok(XmlEvent::End(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if name == "note" && in_note {
                    let dur_ticks = duration_raw * TICKS_PER_QUARTER / divisions;
                    if !is_rest && !step.is_empty() {
                        let pitch = step_alter_octave_to_midi(&step, alter, octave)?;
                        if tie_stop {
                            if let Some(last) = notes.last_mut() {
                                if last.3 && last.0 == pitch && last.1 + last.2 == cursor_tick {
                                    last.2 += dur_ticks;
                                    last.3 = tie_start;
                                    cursor_tick += dur_ticks;
                                    in_note = false;
                                    cur_tag.clear();
                                    buf.clear();
                                    continue;
                                }
                            }
                        }
                        notes.push((pitch, cursor_tick, dur_ticks, tie_start));
                    }
                    cursor_tick += dur_ticks;
                    in_note = false;
                }
                cur_tag.clear();
            }
            Ok(XmlEvent::Eof) => break,
            Err(e) => {
                return Err(HumfolioError::new(
                    ErrorCode::ExportFailed,
                    format!("MusicXML parse error: {e}"),
                ));
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(notes.into_iter().map(|(p, s, d, _)| (p, s, d)).collect())
}

fn pc_to_step_alter(pc: u8, prefer_flats: bool) -> (&'static str, i8) {
    const SHARPS: [(&str, i8); 12] = [
        ("C", 0),
        ("C", 1),
        ("D", 0),
        ("D", 1),
        ("E", 0),
        ("F", 0),
        ("F", 1),
        ("G", 0),
        ("G", 1),
        ("A", 0),
        ("A", 1),
        ("B", 0),
    ];
    const FLATS: [(&str, i8); 12] = [
        ("C", 0),
        ("D", -1),
        ("D", 0),
        ("E", -1),
        ("E", 0),
        ("F", 0),
        ("G", -1),
        ("G", 0),
        ("A", -1),
        ("A", 0),
        ("B", -1),
        ("B", 0),
    ];
    if prefer_flats {
        FLATS[(pc % 12) as usize]
    } else {
        SHARPS[(pc % 12) as usize]
    }
}

fn step_alter_octave_to_midi(step: &str, alter: i32, octave: i32) -> Result<u8> {
    let base = match step {
        "C" => 0,
        "D" => 2,
        "E" => 4,
        "F" => 5,
        "G" => 7,
        "A" => 9,
        "B" => 11,
        _ => {
            return Err(HumfolioError::new(
                ErrorCode::ExportFailed,
                format!("invalid MusicXML pitch step '{step}'"),
            ));
        }
    };
    let midi = (octave + 1) * 12 + base + alter;
    u8::try_from(midi).map_err(|_| {
        HumfolioError::new(
            ErrorCode::ExportFailed,
            format!("MusicXML MIDI pitch {midi} out of range"),
        )
    })
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
