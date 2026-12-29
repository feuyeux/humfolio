#![forbid(unsafe_code)]

//! Standard MIDI Type 1 (`480 PPQ`) export and independent `midly` round-trip verifier (`02 §7.5 / T-S03`).

use std::collections::BTreeMap;

use humfolio_core::{
    Arrangement, ErrorCode, HumfolioError, KeyMode, Melody, Result, TrackRole, TICKS_PER_QUARTER,
};
use midly::num::{u15, u24, u28, u4, u7};
use midly::{
    Format, Header, MetaMessage, MidiMessage, Smf, Timing, Track, TrackEvent, TrackEventKind,
};

/// Export `Melody` + optional `Arrangement` as Type-1 `480 PPQ` MIDI (`02 §7.5`).
///
/// Track 0: tempo/time/key metadata; Track 1: Melody; Tracks 2..N: arrangement backing instruments
/// (all tracks included regardless of preview mute state, `03 §4.2`).
pub fn export_midi(
    melody: &Melody,
    arrangement: Option<&Arrangement>,
    title: &str,
) -> Result<Vec<u8>> {
    // Prepare owned strings for track names (midly TrackEvent borrows slices)
    let meta_name = title.as_bytes().to_vec();
    let melody_name = b"Melody".to_vec();
    let arr_names: Vec<Vec<u8>> = arrangement
        .map(|a| {
            a.tracks
                .iter()
                .filter(|t| t.role.is_backing() && !t.events.is_empty())
                .map(|t| t.name.as_bytes().to_vec())
                .collect()
        })
        .unwrap_or_default();

    let mut tracks: Vec<Track<'_>> = Vec::new();

    // Track 0: Meta (Tempo, TimeSig, KeySig)
    let us_per_quarter = 60_000_000u32 / u32::from(melody.bpm().max(50));
    let meta_track: Track<'_> = vec![
        TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::TrackName(&meta_name)),
        },
        TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::Tempo(u24::new(us_per_quarter))),
        },
        TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::TimeSignature(
                melody.meter().beats_per_bar(),
                2, // denominator 2^2 = 4
                24,
                8,
            )),
        },
        TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::KeySignature(
                melody.key_sig().fifths,
                melody.key_sig().mode == KeyMode::Minor,
            )),
        },
        TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
        },
    ];
    tracks.push(meta_track);

    // Track 1: Immutable Melody (channel 0)
    let mel_events: Vec<(u64, u64, u8, u8)> = melody
        .notes()
        .iter()
        .map(|n| (n.onset_tick, n.duration_tick, n.pitch, 92))
        .collect();
    let lead_prog = arrangement.map_or(TrackRole::MelodyGuide.gm_program(), |a| {
        a.lead_timbre.gm_program()
    });
    tracks.push(build_note_track(
        &melody_name,
        TrackRole::MelodyGuide,
        lead_prog,
        &mel_events,
    ));

    // Tracks 2..N: Backing instruments
    if let Some(arr) = arrangement {
        let backing_tracks: Vec<_> = arr
            .tracks
            .iter()
            .filter(|t| t.role.is_backing() && !t.events.is_empty())
            .collect();
        for (tr, name_bytes) in backing_tracks.iter().zip(arr_names.iter()) {
            let evs: Vec<(u64, u64, u8, u8)> = tr
                .events
                .iter()
                .map(|e| (e.onset_tick, e.duration_tick, e.pitch, e.velocity))
                .collect();
            tracks.push(build_note_track(
                name_bytes,
                tr.role,
                tr.effective_gm_program(),
                &evs,
            ));
        }
    }

    let header = Header {
        format: Format::Parallel,
        timing: Timing::Metrical(u15::new(TICKS_PER_QUARTER as u16)),
    };
    let smf = Smf { header, tracks };
    let mut out = Vec::new();
    smf.write_std(&mut out).map_err(|e| {
        HumfolioError::new(ErrorCode::ExportFailed, format!("MIDI write failed: {e}"))
    })?;
    Ok(out)
}

fn build_note_track<'a>(
    name: &'a [u8],
    role: TrackRole,
    gm_program: u8,
    notes: &[(u64, u64, u8, u8)],
) -> Track<'a> {
    let ch = u4::new(role.midi_channel());
    let mut track: Track<'a> = vec![TrackEvent {
        delta: u28::new(0),
        kind: TrackEventKind::Meta(MetaMessage::TrackName(name)),
    }];
    if role != TrackRole::Drums {
        track.push(TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Midi {
                channel: ch,
                message: MidiMessage::ProgramChange {
                    program: u7::new(gm_program.min(127)),
                },
            },
        });
    }

    // (abs_tick, is_note_on, pitch, vel) — NoteOff (false) sorted BEFORE NoteOn (true) at exact same tick
    // so repeated same-pitch notes cleanly re-trigger!
    let mut raw: Vec<(u64, bool, u8, u8)> = Vec::with_capacity(notes.len() * 2);
    for &(onset, dur, pitch, vel) in notes {
        raw.push((onset, true, pitch.min(127), vel.clamp(1, 127)));
        raw.push((onset + dur, false, pitch.min(127), 0));
    }
    raw.sort_by_key(|&(t, is_on, p, _)| (t, is_on, p));

    let mut prev_tick = 0u64;
    for (abs_t, is_on, pitch, vel) in raw {
        let delta = abs_t.saturating_sub(prev_tick);
        prev_tick = abs_t;
        let msg = if is_on {
            MidiMessage::NoteOn {
                key: u7::new(pitch),
                vel: u7::new(vel),
            }
        } else {
            MidiMessage::NoteOff {
                key: u7::new(pitch),
                vel: u7::new(0),
            }
        };
        track.push(TrackEvent {
            delta: u28::new(delta.min(u28::max_value().as_int() as u64) as u32),
            kind: TrackEventKind::Midi {
                channel: ch,
                message: msg,
            },
        });
    }
    track.push(TrackEvent {
        delta: u28::new(0),
        kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
    });
    track
}

/// Independent `midly` round-trip inspection summary (`T-S03`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiRoundtrip {
    pub ppq: u16,
    pub track_count: usize,
    pub melody_notes: Vec<(u8, u64, u64)>,
}

/// Independent `midly` round-trip reader returning `(ppq, track_count, melody_notes)` (`T-S03`).
pub fn parse_midi_melody_roundtrip(bytes: &[u8]) -> Result<MidiRoundtrip> {
    let smf = Smf::parse(bytes).map_err(|e| {
        HumfolioError::new(ErrorCode::ExportFailed, format!("MIDI parse failed: {e}"))
    })?;
    if smf.header.format != Format::Parallel {
        return Err(HumfolioError::new(
            ErrorCode::ExportFailed,
            "expected MIDI Type 1 (Parallel)",
        ));
    }
    let ppq = match smf.header.timing {
        Timing::Metrical(t) => t.as_int(),
        Timing::Timecode(_, _) => {
            return Err(HumfolioError::new(
                ErrorCode::ExportFailed,
                "expected metrical PPQ timing",
            ));
        }
    };
    let track_count = smf.tracks.len();
    let mel_track = smf.tracks.get(1).ok_or_else(|| {
        HumfolioError::new(ErrorCode::ExportFailed, "MIDI missing melody track 1")
    })?;

    let mut abs_tick = 0u64;
    let mut active: BTreeMap<u8, u64> = BTreeMap::new();
    let mut notes = Vec::new();

    for ev in mel_track {
        abs_tick += u64::from(ev.delta.as_int());
        if let TrackEventKind::Midi { message, .. } = ev.kind {
            match message {
                MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => {
                    active.insert(key.as_int(), abs_tick);
                }
                MidiMessage::NoteOff { key, .. } | MidiMessage::NoteOn { key, .. } => {
                    if let Some(start) = active.remove(&key.as_int()) {
                        if abs_tick > start {
                            notes.push((key.as_int(), start, abs_tick - start));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    notes.sort_by_key(|&(_, onset, _)| onset);
    Ok(MidiRoundtrip {
        ppq,
        track_count,
        melody_notes: notes,
    })
}
