#![forbid(unsafe_code)]

//! Humfolio offline synthesizer (`WP-09 / 02 §7.5`):
//! - Supports `RustySynth` SoundFont (`.sf2`) rendering when a licensed SF2 is provided
//! - Built-in zero-external-license polyphonic acoustic synthesizer (piano, electric piano, bass, drums)
//! - Hard Pure-Backing bus isolation guard (`I-05 / T-S02`)
//! - FollowVocal vs SteadyTempo rendering with peak/silence/non-finite validation

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "Synthesis sample indices and gain arithmetic stay within validated 48 kHz bounds and non-negative lengths."
)]

mod voices;

use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use humfolio_core::quantize::covers_follow_vocal;
use humfolio_core::{
    steady_tick_to_frame, Arrangement, ArrangementTrack, BeatMap, ErrorCode, HumfolioError,
    LeadTimbre, Melody, PlaybackMode, Result, TrackRole, SAMPLE_RATE,
};
use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};

use crate::voices::{render_drum_hit, render_pitched_note, role_pan, SynthVoice};

/// Output stereo `48 kHz f32` buffer plus loudness & peak diagnostics.
#[derive(Clone, Debug)]
pub struct RenderedAudio {
    pub sample_rate: u64,
    pub channels: u16,
    /// Interleaved stereo `f32` samples (`[L0, R0, L1, R1, ...]`).
    pub stereo_interleaved: Vec<f32>,
    pub frame_count: u64,
    pub peak_abs: f32,
    pub rms_db: f32,
}

/// Bus mixing mode enforcing `I-04` and `I-05` (`T-S02`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MixBusMode {
    /// Backing tracks ONLY (`I-05`: MUST reject `MelodyGuide` or raw vocal input).
    PureBacking,
    /// Vocal + Backing (`I-04`: requires `FollowVocal` + reliable `BeatMap`).
    VocalMix,
    /// Audition with piano melody guide + backing.
    GuideAudition,
}

/// Optional SoundFont handle loaded into `RustySynth`.
#[derive(Debug)]
pub struct Sf2Bank {
    sf: Arc<SoundFont>,
}

impl Sf2Bank {
    pub fn from_bytes(sf2_bytes: &[u8]) -> Result<Self> {
        let mut cursor = Cursor::new(sf2_bytes);
        let sf = SoundFont::new(&mut cursor).map_err(|e| {
            HumfolioError::new(
                ErrorCode::ExportFailed,
                format!("invalid SF2 SoundFont: {e}"),
            )
        })?;
        Ok(Self { sf: Arc::new(sf) })
    }

    /// Load a local `.sf2` SoundFont bank from disk (offline-only).
    pub fn from_path(path: &Path) -> Result<Self> {
        let bytes = fs::read(path).map_err(|e| {
            HumfolioError::new(
                ErrorCode::ExportFailed,
                format!("failed to read SF2 file {}: {e}", path.display()),
            )
        })?;
        Self::from_bytes(&bytes)
    }
}

/// Render an arrangement offline to stereo `48 kHz f32` PCM (`02 §7.5 / §10.1 T-S02`).
///
/// Enforces:
/// - `I-01`: verifies `arrangement.melody_id == melody.melody_id()`
/// - `I-04`: `VocalMix` requires `FollowVocal` + reliable `BeatMap`
/// - `I-05`: `PureBacking` strictly rejects any `MelodyGuide` track OR non-None `vocal_pcm_48k` (`EXPORT_FAILED`),
///   and rejects all-muted backing tracks (`AUDIO_ALL_MUTED`)!
#[expect(
    clippy::too_many_arguments,
    reason = "the offline renderer mirrors the normative mix inputs"
)]
pub fn render_arrangement_offline(
    melody: &Melody,
    arrangement: &Arrangement,
    mode: PlaybackMode,
    bus: MixBusMode,
    beat_map: Option<&BeatMap>,
    vocal_pcm_48k: Option<&[f32]>,
    vocal_channels: u16,
    sf2: Option<&Sf2Bank>,
    steady_bpm_override: Option<u16>,
) -> Result<RenderedAudio> {
    render_arrangement_offline_with_lead(
        melody,
        arrangement,
        mode,
        bus,
        beat_map,
        vocal_pcm_48k,
        vocal_channels,
        sf2,
        steady_bpm_override,
        LeadTimbre::Piano,
    )
}

/// Render ONLY the locked lead melody using the selected instrument timbre (audition helper; never pure backing).
pub fn render_melody_only_offline(
    melody: &Melody,
    mode: PlaybackMode,
    beat_map: Option<&BeatMap>,
    lead_timbre: LeadTimbre,
    sf2: Option<&Sf2Bank>,
    steady_bpm_override: Option<u16>,
) -> Result<RenderedAudio> {
    let empty_arr = Arrangement {
        arrangement_id: "melody_only".into(),
        project_id: melody.project_id().to_string(),
        melody_id: melody.melody_id().to_string(),
        parent_arrangement_id: None,
        style: humfolio_core::Style::PianoBallad,
        seed: 0,
        density: Default::default(),
        harmony_flavor: Default::default(),
        lead_timbre: Default::default(),
        template_version: "1.0.0".into(),
        chords: vec![],
        fixed_bars: vec![],
        tracks: vec![],
        favorited: false,
        created_at: 0,
    };
    render_arrangement_offline_with_lead(
        melody,
        &empty_arr,
        mode,
        MixBusMode::GuideAudition,
        beat_map,
        None,
        1,
        sf2,
        steady_bpm_override,
        lead_timbre,
    )
}

/// Same as `render_arrangement_offline`, with an explicit instrument timbre for the audition-only `MelodyGuide`.
#[expect(
    clippy::too_many_arguments,
    reason = "the offline renderer mirrors the normative mix inputs plus audition lead timbre"
)]
pub fn render_arrangement_offline_with_lead(
    melody: &Melody,
    arrangement: &Arrangement,
    mode: PlaybackMode,
    bus: MixBusMode,
    beat_map: Option<&BeatMap>,
    vocal_pcm_48k: Option<&[f32]>,
    vocal_channels: u16,
    sf2: Option<&Sf2Bank>,
    steady_bpm_override: Option<u16>,
    lead_timbre: LeadTimbre,
) -> Result<RenderedAudio> {
    if arrangement.melody_id != melody.melody_id() {
        return Err(HumfolioError::new(
            ErrorCode::MelodyChanged,
            "arrangement melodyId mismatch",
        ));
    }

    // Hard I-05 guard: PureBacking MUST NEVER accept MelodyGuide tracks or raw vocal audio!
    if bus == MixBusMode::PureBacking {
        if vocal_pcm_48k.is_some() {
            return Err(HumfolioError::new(
                ErrorCode::ExportFailed,
                "I-05 violation: raw vocal audio injected into PureBacking export bus",
            ));
        }
        if arrangement
            .tracks
            .iter()
            .any(|t| !t.muted && t.role == TrackRole::MelodyGuide && !t.events.is_empty())
        {
            return Err(HumfolioError::new(
                ErrorCode::ExportFailed,
                "I-05 violation: MelodyGuide track injected into PureBacking export bus",
            ));
        }
    }

    // Hard I-05 guard: all backing tracks muted -> AUDIO_ALL_MUTED
    if matches!(bus, MixBusMode::PureBacking | MixBusMode::VocalMix)
        && !arrangement.has_active_backing_track()
    {
        return Err(HumfolioError::new(
            ErrorCode::AudioAllMuted,
            "all backing tracks are muted; enable at least one backing track before export",
        ));
    }

    if bus == MixBusMode::VocalMix && mode != PlaybackMode::FollowVocal {
        return Err(HumfolioError::new(
            ErrorCode::InvalidBeatMap,
            "VocalMix requires FollowVocal playback mode",
        ));
    }
    // Choose one clock for the whole render. Switching to absolute steady time
    // at a missing anchor can place note-off before note-on.
    if mode == PlaybackMode::FollowVocal
        && !beat_map.is_some_and(|map| covers_follow_vocal(map, melody, Some(arrangement)))
    {
        return Err(HumfolioError::new(
            ErrorCode::InvalidBeatMap,
            "FollowVocal needs a reliable map covering every note. Realign or use steady tempo.",
        ));
    }

    let bpm = steady_bpm_override.unwrap_or(melody.bpm());
    let tick_to_frame = |tick: u64| -> Result<usize> {
        let frame = match mode {
            PlaybackMode::FollowVocal => beat_map.and_then(|map| map.frame_at(tick)),
            PlaybackMode::SteadyTempo => steady_tick_to_frame(tick, bpm),
        };
        frame.and_then(|f| usize::try_from(f).ok()).ok_or_else(|| {
            HumfolioError::new(
                ErrorCode::InvalidBeatMap,
                "event outside the playback clock",
            )
        })
    };

    // Determine total render length with 1.0 s natural release tail (`02 §7.5`)
    let tail_frames = SAMPLE_RATE as usize;
    let mut max_end_frame = tick_to_frame(melody.end_tick())?;
    for tr in &arrangement.tracks {
        if tr.muted {
            continue;
        }
        for ev in &tr.events {
            let end_f = tick_to_frame(ev.onset_tick + ev.duration_tick)?;
            max_end_frame = max_end_frame.max(end_f);
        }
    }
    if bus == MixBusMode::VocalMix {
        if let Some(vp) = vocal_pcm_48k {
            let v_frames = vp.len() / vocal_channels.max(1) as usize;
            max_end_frame = max_end_frame.max(v_frames);
        }
    }
    let total_frames = max_end_frame + tail_frames;
    let mut stereo = vec![0.0f32; total_frames * 2];

    // Render backing tracks (and optional guide track ONLY in GuideAudition mode)
    for tr in &arrangement.tracks {
        if tr.muted || tr.events.is_empty() {
            continue;
        }
        if bus != MixBusMode::GuideAudition && !tr.role.is_backing() {
            continue;
        }
        if let Some(bank) = sf2 {
            render_track_rustysynth(tr, bank, &tick_to_frame, &mut stereo, None)?;
        } else {
            render_track_builtin(tr, &tick_to_frame, &mut stereo, None)?;
        }
    }

    // Add guide melody instrument in GuideAudition mode
    if bus == MixBusMode::GuideAudition {
        let guide_track = ArrangementTrack {
            track_id: "guide".into(),
            name: "Melody Guide".into(),
            role: TrackRole::MelodyGuide,
            timbre: None,
            gain_db: 0.5,
            muted: false,
            events: melody
                .notes()
                .iter()
                .map(|n| humfolio_core::TrackEvent {
                    bar_index: 1,
                    pitch: n.pitch,
                    onset_tick: n.onset_tick,
                    duration_tick: n.duration_tick,
                    velocity: 98,
                })
                .collect(),
        };
        if let Some(bank) = sf2 {
            render_track_rustysynth(
                &guide_track,
                bank,
                &tick_to_frame,
                &mut stereo,
                Some(lead_timbre),
            )?;
        } else {
            render_track_builtin(&guide_track, &tick_to_frame, &mut stereo, Some(lead_timbre))?;
        }
    }

    // Mix untouched original vocal ONLY in VocalMix mode (`I-02 / I-04 / I-05`)
    if bus == MixBusMode::VocalMix {
        if let Some(vp) = vocal_pcm_48k {
            let vch = vocal_channels.max(1) as usize;
            let vframes = (vp.len() / vch).min(total_frames);
            for f in 0..vframes {
                let l = vp[f * vch];
                let r = if vch >= 2 { vp[f * vch + 1] } else { l };
                stereo[f * 2] += l;
                stereo[f * 2 + 1] += r;
            }
        }
    }

    // Loudness matching, soft limiter (zero clipping > 0.98), non-finite & silence checks (`02 §7.5`)
    let mut peak = 0.0f32;
    let mut sum_sq = 0.0f64;
    for s in &mut stereo {
        if !s.is_finite() {
            return Err(HumfolioError::new(
                ErrorCode::ExportFailed,
                "synthesizer produced non-finite sample",
            ));
        }
        // Soft saturation limiting above 0.90 to avoid digital hard clipping
        if s.abs() > 0.90 {
            *s = s.signum() * (0.90 + 0.08 * ((*s).abs() - 0.90).tanh());
        }
        peak = peak.max(s.abs());
        sum_sq += f64::from(*s) * f64::from(*s);
    }

    if peak < 1e-5 {
        return Err(HumfolioError::new(
            ErrorCode::ExportFailed,
            "rendered audio is completely silent",
        ));
    }

    let rms = (sum_sq / stereo.len() as f64).sqrt() as f32;
    let rms_db = 20.0 * rms.max(1e-9).log10();

    Ok(RenderedAudio {
        sample_rate: SAMPLE_RATE,
        channels: 2,
        frame_count: total_frames as u64,
        stereo_interleaved: stereo,
        peak_abs: peak,
        rms_db,
    })
}

fn render_track_rustysynth(
    track: &ArrangementTrack,
    bank: &Sf2Bank,
    tick_to_frame: &impl Fn(u64) -> Result<usize>,
    stereo: &mut [f32],
    lead_timbre: Option<LeadTimbre>,
) -> Result<()> {
    let settings = SynthesizerSettings::new(SAMPLE_RATE as i32);
    let mut synth = Synthesizer::new(&bank.sf, &settings).map_err(|e| {
        HumfolioError::new(
            ErrorCode::ExportFailed,
            format!("RustySynth init failed: {e}"),
        )
    })?;
    let ch = i32::from(track.role.midi_channel());
    if track.role != TrackRole::Drums {
        let prog = if track.role == TrackRole::MelodyGuide {
            lead_timbre.unwrap_or_default().gm_program()
        } else {
            track.effective_gm_program()
        };
        synth.process_midi_message(ch, 0xC0, i32::from(prog), 0);
    } else if let Some(timbre) = track.timbre {
        synth.process_midi_message(ch, 0xC0, i32::from(timbre.gm_program()), 0);
    }
    let gain = 10.0f32.powf(track.gain_db / 20.0);

    // Schedule sorted NoteOn/NoteOff frame events
    let mut msgs: Vec<(usize, bool, i32, i32)> = Vec::with_capacity(track.events.len() * 2);
    for ev in &track.events {
        let on_f = tick_to_frame(ev.onset_tick)?;
        let off_f = tick_to_frame(ev.onset_tick + ev.duration_tick)?;
        msgs.push((on_f, true, i32::from(ev.pitch), i32::from(ev.velocity)));
        msgs.push((off_f, false, i32::from(ev.pitch), 0));
    }
    msgs.sort_by_key(|m| (m.0, m.1)); // NoteOff before NoteOn at exact same frame

    let total_frames = stereo.len() / 2;
    let block = 256usize;
    let mut left = vec![0.0f32; block];
    let mut right = vec![0.0f32; block];
    let mut msg_idx = 0usize;
    let mut pos = 0usize;

    while pos < total_frames {
        let chunk = block.min(total_frames - pos);
        while msg_idx < msgs.len() && msgs[msg_idx].0 < pos + chunk {
            let (_, is_on, pitch, vel) = msgs[msg_idx];
            if is_on {
                synth.note_on(ch, pitch, vel);
            } else {
                synth.note_off(ch, pitch);
            }
            msg_idx += 1;
        }
        synth.render(&mut left[..chunk], &mut right[..chunk]);
        for i in 0..chunk {
            stereo[(pos + i) * 2] += left[i] * gain;
            stereo[(pos + i) * 2 + 1] += right[i] * gain;
        }
        pos += chunk;
    }
    Ok(())
}

/// Built-in harmonic acoustic & electronic synthesizer (clean offline fallback with zero external SF2 licensing risk).
fn render_track_builtin(
    track: &ArrangementTrack,
    tick_to_frame: &impl Fn(u64) -> Result<usize>,
    stereo: &mut [f32],
    lead_timbre: Option<LeadTimbre>,
) -> Result<()> {
    let total_frames = stereo.len() / 2;
    let gain = 10.0f32.powf(track.gain_db / 20.0) * 0.22;
    let pan = role_pan(track.role);
    let voice = if track.role == TrackRole::MelodyGuide {
        SynthVoice::from_lead(lead_timbre.unwrap_or_default())
    } else {
        SynthVoice::from_track_timbre(track.effective_timbre())
    };
    let drum_kit = track.effective_timbre();

    for ev in &track.events {
        let start = tick_to_frame(ev.onset_tick)?;
        if start >= total_frames {
            continue;
        }
        let vel = f32::from(ev.velocity) / 127.0;
        let amp = gain * vel;

        if track.role == TrackRole::Drums {
            render_drum_hit(drum_kit, ev.pitch, start, amp, pan, stereo);
            continue;
        }

        let end = tick_to_frame(ev.onset_tick + ev.duration_tick)?.min(total_frames);
        render_pitched_note(voice, ev.pitch, start, end, amp, pan, stereo);
    }
    Ok(())
}
