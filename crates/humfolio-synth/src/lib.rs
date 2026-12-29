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

use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use humfolio_core::{
    steady_tick_to_frame, Arrangement, ArrangementTrack, BeatMap, ErrorCode, HumfolioError,
    LeadTimbre, Melody, PlaybackMode, Result, TrackRole, SAMPLE_RATE,
};
use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};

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

    // Hard I-04 guard: VocalMix requires FollowVocal + reliable BeatMap belonging to melody
    if bus == MixBusMode::VocalMix {
        if mode != PlaybackMode::FollowVocal {
            return Err(HumfolioError::new(
                ErrorCode::InvalidBeatMap,
                "VocalMix requires FollowVocal playback mode",
            ));
        }
        let ok = beat_map.is_some_and(|bm| bm.is_reliable_for(melody.melody_id()));
        if !ok {
            return Err(HumfolioError::new(
                ErrorCode::InvalidBeatMap,
                "VocalMix disabled because BeatMap is missing or unreliable",
            ));
        }
    }

    let bpm = steady_bpm_override.unwrap_or(melody.bpm());
    let tick_to_frame = |tick: u64| -> u64 {
        match (mode, beat_map) {
            (PlaybackMode::FollowVocal, Some(bm)) if bm.is_reliable_for(melody.melody_id()) => {
                if let Some(f) = bm.frame_at(tick) {
                    f
                } else {
                    steady_tick_to_frame(tick, bpm).unwrap_or(0)
                }
            }
            _ => steady_tick_to_frame(tick, bpm).unwrap_or(0),
        }
    };

    // Determine total render length with 1.0 s natural release tail (`02 §7.5`)
    let tail_frames = SAMPLE_RATE as usize;
    let mut max_end_frame = tick_to_frame(melody.end_tick()) as usize;
    for tr in &arrangement.tracks {
        if tr.muted {
            continue;
        }
        for ev in &tr.events {
            let end_f = tick_to_frame(ev.onset_tick + ev.duration_tick) as usize;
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
            render_track_builtin(tr, &tick_to_frame, &mut stereo, None);
        }
    }

    // Add guide melody instrument in GuideAudition mode
    if bus == MixBusMode::GuideAudition {
        let guide_track = ArrangementTrack {
            track_id: "guide".into(),
            name: "Melody Guide".into(),
            role: TrackRole::MelodyGuide,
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
            render_track_builtin(&guide_track, &tick_to_frame, &mut stereo, Some(lead_timbre));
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
    tick_to_frame: &impl Fn(u64) -> u64,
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
            track.role.gm_program()
        };
        synth.process_midi_message(ch, 0xC0, i32::from(prog), 0);
    }
    let gain = 10.0f32.powf(track.gain_db / 20.0);

    // Schedule sorted NoteOn/NoteOff frame events
    let mut msgs: Vec<(usize, bool, i32, i32)> = Vec::with_capacity(track.events.len() * 2);
    for ev in &track.events {
        let on_f = tick_to_frame(ev.onset_tick) as usize;
        let off_f = tick_to_frame(ev.onset_tick + ev.duration_tick) as usize;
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

/// Built-in harmonic acoustic synthesizer (clean offline fallback with zero external SF2 licensing risk).
fn render_track_builtin(
    track: &ArrangementTrack,
    tick_to_frame: &impl Fn(u64) -> u64,
    stereo: &mut [f32],
    lead_timbre: Option<LeadTimbre>,
) {
    let total_frames = stereo.len() / 2;
    let gain = 10.0f32.powf(track.gain_db / 20.0) * 0.22;
    let (pan_l, pan_r) = match track.role {
        TrackRole::Piano => (0.94f32, 1.06f32),
        TrackRole::Keyboard => (1.08f32, 0.92f32),
        TrackRole::Guitar => (1.12f32, 0.88f32),
        TrackRole::Strings => (1.04f32, 1.04f32),
        TrackRole::Bass => (1.0f32, 1.0f32),
        TrackRole::Drums => (0.96f32, 1.04f32),
        TrackRole::MelodyGuide => (1.0f32, 1.0f32),
    };
    let effective_role = if track.role == TrackRole::MelodyGuide {
        match lead_timbre.unwrap_or_default() {
            LeadTimbre::Piano => TrackRole::Piano,
            LeadTimbre::ElectricPiano => TrackRole::Keyboard,
            LeadTimbre::Strings => TrackRole::Strings,
            LeadTimbre::Flute => TrackRole::MelodyGuide, // handled as flute branch below
        }
    } else {
        track.role
    };

    for ev in &track.events {
        let start = tick_to_frame(ev.onset_tick) as usize;
        if start >= total_frames {
            continue;
        }
        let vel = f32::from(ev.velocity) / 127.0;
        let amp = gain * vel;

        if track.role == TrackRole::Drums {
            render_drum_hit(ev.pitch, start, amp, pan_l, pan_r, stereo);
            continue;
        }

        let end = (tick_to_frame(ev.onset_tick + ev.duration_tick) as usize).min(total_frames);
        let release = match effective_role {
            TrackRole::Piano => (SAMPLE_RATE as usize) / 4, // 250 ms
            TrackRole::Keyboard => (SAMPLE_RATE as usize) / 5,
            TrackRole::Guitar => (SAMPLE_RATE as usize) / 3,
            TrackRole::Strings => (SAMPLE_RATE as usize) * 9 / 20, // 450 ms swell tail
            TrackRole::Bass => (SAMPLE_RATE as usize) / 10,
            TrackRole::MelodyGuide => (SAMPLE_RATE as usize) / 7, // flute tail
            TrackRole::Drums => 0,
        };
        let render_end = (end + release).min(total_frames);
        let freq = 440.0 * 2.0f64.powf((f64::from(ev.pitch) - 69.0) / 12.0);
        let attack = match effective_role {
            TrackRole::Strings => (SAMPLE_RATE as usize) * 18 / 100, // 180 ms bowed attack
            TrackRole::MelodyGuide => (SAMPLE_RATE as usize) * 45 / 1000, // 45 ms flute tonguing
            TrackRole::Guitar => 180usize,
            _ => 340usize,
        };
        let note_len = end.saturating_sub(start).max(1);
        let mut breath_rng: u32 = 0x9e37_79b9 ^ (start as u32) ^ (u32::from(ev.pitch) << 8);

        for f in start..render_end {
            let k = f - start;
            let t = k as f64 / SAMPLE_RATE as f64;
            let sustain_decay = match effective_role {
                TrackRole::Strings | TrackRole::MelodyGuide => 0.15,
                TrackRole::Guitar => 2.8,
                TrackRole::Keyboard => 1.3,
                TrackRole::Bass => 2.1,
                _ => 1.6,
            };
            let env = if k < attack {
                k as f64 / attack.max(1) as f64
            } else if k < note_len {
                (-sustain_decay * (k - attack) as f64 / SAMPLE_RATE as f64).exp()
            } else {
                let rel_k = (k - note_len) as f64;
                let base_e = (-sustain_decay * note_len.saturating_sub(attack) as f64
                    / SAMPLE_RATE as f64)
                    .exp();
                base_e * (1.0 - rel_k / release.max(1) as f64).max(0.0)
            };
            let phase = std::f64::consts::TAU * freq * t;
            let sample = match effective_role {
                TrackRole::Bass => {
                    (0.72 * phase.sin()
                        + 0.24 * (2.0 * phase).sin()
                        + 0.08 * (3.0 * phase).sin() * (-5.0 * t).exp())
                        * env
                }
                TrackRole::Keyboard => {
                    // Warm Rhodes-like electric piano with soft bell overtone + gentle 4.5 Hz tremolo
                    let trem = 0.88 + 0.12 * (std::f64::consts::TAU * 4.5 * t).sin();
                    let tine = (-6.5 * t).exp();
                    (0.66 * phase.sin()
                        + 0.20 * (2.0 * phase).sin() * tine
                        + 0.14 * (4.0 * phase).sin() * tine * tine)
                        * env
                        * trem
                }
                TrackRole::Guitar => {
                    // Plucked acoustic guitar: bright overtones decaying quickly into warm body
                    let b1 = (-3.2 * t).exp();
                    let b2 = (-7.0 * t).exp();
                    (0.56 * phase.sin()
                        + 0.26 * (2.0 * phase).sin() * b1
                        + 0.16 * (3.0 * phase).sin() * b2
                        + 0.10 * (4.0 * phase).sin() * b2 * b2
                        + 0.06 * (5.0 * phase).sin() * b2 * b2)
                        * env
                }
                TrackRole::Strings => {
                    // Three slightly detuned bowed ensemble voices for chorus warmth
                    let p_lo = std::f64::consts::TAU * (freq * 0.9965) * t;
                    let p_hi = std::f64::consts::TAU * (freq * 1.0035) * t;
                    let voice =
                        |p: f64| 0.58 * p.sin() + 0.24 * (2.0 * p).sin() + 0.12 * (3.0 * p).sin();
                    (voice(phase) * 0.42 + voice(p_lo) * 0.29 + voice(p_hi) * 0.29) * env * 0.72
                }
                TrackRole::MelodyGuide => {
                    // Expressive flute lead: pure tone + soft vibrato after onset + subtle breath air
                    breath_rng = breath_rng
                        .wrapping_mul(1_664_525)
                        .wrapping_add(1_013_904_223);
                    let noise = (f64::from(breath_rng >> 16) / 32768.0) - 1.0;
                    let vib_depth = (t / 0.22).clamp(0.0, 1.0) * 0.0055;
                    let vib = 1.0 + vib_depth * (std::f64::consts::TAU * 5.2 * t).sin();
                    let pv = std::f64::consts::TAU * (freq * vib) * t;
                    (0.76 * pv.sin()
                        + 0.16 * (2.0 * pv).sin()
                        + 0.05 * (3.0 * pv).sin()
                        + 0.03 * noise)
                        * env
                        * 0.92
                }
                _ => {
                    // Acoustic grand piano: rich harmonic stack + brief hammer click
                    let h_decay = (-4.2 * t).exp();
                    let hammer = (-60.0 * t).exp() * 0.09;
                    (0.60 * phase.sin()
                        + 0.24 * (2.0 * phase).sin() * h_decay
                        + 0.11 * (3.0 * phase).sin() * h_decay * h_decay
                        + 0.05 * (4.0 * phase).sin() * h_decay * h_decay
                        + hammer * (5.0 * phase).sin())
                        * env
                }
            } as f32;

            stereo[f * 2] += sample * amp * pan_l;
            stereo[f * 2 + 1] += sample * amp * pan_r;
        }
    }
}

fn render_drum_hit(pitch: u8, start: usize, amp: f32, pan_l: f32, pan_r: f32, stereo: &mut [f32]) {
    let total_frames = stereo.len() / 2;
    let len = (SAMPLE_RATE as usize / 6).min(total_frames.saturating_sub(start));
    let mut rng: u32 = 0x1234_5678 ^ (start as u32) ^ (u32::from(pitch) << 16);
    for k in 0..len {
        let t = k as f64 / SAMPLE_RATE as f64;
        // LCG deterministic noise for snare/hihat
        rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = ((rng >> 16) as f32 / 32768.0) - 1.0;

        let s = match pitch {
            36 => {
                // Kick: pitch-swept sine 120 Hz -> 48 Hz
                let f_inst = 48.0 + 72.0 * (-28.0 * t).exp();
                let env = (-16.0 * t).exp();
                (env * (std::f64::consts::TAU * f_inst * t).sin()) as f32 * 1.4
            }
            38 => {
                // Snare: body 190 Hz + crisp noise burst
                let body = (-22.0 * t).exp() * (std::f64::consts::TAU * 190.0 * t).sin();
                let burst = (-30.0 * t).exp() as f32 * noise;
                (body as f32 * 0.45 + burst * 0.55) * 1.1
            }
            42 => {
                // Closed hi-hat: short high-passed noise tick
                let env = (-65.0 * t).exp() as f32;
                noise * env * 0.5
            }
            _ => {
                // Mid tom: 140 Hz -> 95 Hz
                let f_inst = 95.0 + 45.0 * (-18.0 * t).exp();
                ((-14.0 * t).exp() * (std::f64::consts::TAU * f_inst * t).sin()) as f32
            }
        };
        stereo[(start + k) * 2] += s * amp * pan_l;
        stereo[(start + k) * 2 + 1] += s * amp * pan_r;
    }
}
