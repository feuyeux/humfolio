#![forbid(unsafe_code)]

//! Built-in polyphonic acoustic & electronic voice synthesizer patches and drum kits
//! for offline audition and WAV export (`humfolio-synth`).

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "Synthesis sample indices and envelope arithmetic stay within validated 48 kHz bounds."
)]

use std::f64::consts::TAU;

use humfolio_core::{LeadTimbre, TrackRole, TrackTimbre, SAMPLE_RATE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SynthVoice {
    GrandPiano,
    BrightPiano,
    RhodesEp,
    FmEp,
    WarmOrgan,
    SteelGuitar,
    NylonGuitar,
    CleanElectric,
    StringEnsemble,
    SlowStrings,
    PizzicatoStrings,
    WarmPad,
    DreamPad,
    ChoirPad,
    OrchestralHarp,
    Celesta,
    Marimba,
    FingerBass,
    AcousticBass,
    SynthBass,
    SoloViolin,
    Flute,
    Saxophone,
    SynthLead,
}

impl SynthVoice {
    pub(crate) const fn from_lead(lead: LeadTimbre) -> Self {
        match lead {
            LeadTimbre::Piano => Self::GrandPiano,
            LeadTimbre::ElectricPiano => Self::RhodesEp,
            LeadTimbre::AcousticGuitar => Self::SteelGuitar,
            LeadTimbre::Strings => Self::StringEnsemble,
            LeadTimbre::Violin => Self::SoloViolin,
            LeadTimbre::Flute => Self::Flute,
            LeadTimbre::Saxophone => Self::Saxophone,
            LeadTimbre::SynthLead => Self::SynthLead,
        }
    }

    pub(crate) const fn from_track_timbre(timbre: TrackTimbre) -> Self {
        match timbre {
            TrackTimbre::GrandPiano
            | TrackTimbre::PopKit
            | TrackTimbre::SoftBrushKit
            | TrackTimbre::ElectronicKit => Self::GrandPiano,
            TrackTimbre::BrightPiano => Self::BrightPiano,
            TrackTimbre::RhodesEp => Self::RhodesEp,
            TrackTimbre::FmEp => Self::FmEp,
            TrackTimbre::WarmOrgan => Self::WarmOrgan,
            TrackTimbre::SteelGuitar => Self::SteelGuitar,
            TrackTimbre::NylonGuitar => Self::NylonGuitar,
            TrackTimbre::CleanElectric => Self::CleanElectric,
            TrackTimbre::StringEnsemble => Self::StringEnsemble,
            TrackTimbre::SlowStrings => Self::SlowStrings,
            TrackTimbre::PizzicatoStrings => Self::PizzicatoStrings,
            TrackTimbre::WarmPad => Self::WarmPad,
            TrackTimbre::DreamPad => Self::DreamPad,
            TrackTimbre::ChoirPad => Self::ChoirPad,
            TrackTimbre::OrchestralHarp => Self::OrchestralHarp,
            TrackTimbre::Celesta => Self::Celesta,
            TrackTimbre::Marimba => Self::Marimba,
            TrackTimbre::FingerBass => Self::FingerBass,
            TrackTimbre::AcousticBass => Self::AcousticBass,
            TrackTimbre::SynthBass => Self::SynthBass,
        }
    }
}

pub(crate) const fn role_pan(role: TrackRole) -> (f32, f32) {
    match role {
        TrackRole::Piano => (0.93, 1.07),
        TrackRole::Keyboard => (1.08, 0.92),
        TrackRole::Guitar => (1.13, 0.87),
        TrackRole::Strings => (0.95, 1.05),
        TrackRole::Pad => (1.03, 1.03),
        TrackRole::Pluck => (0.87, 1.13),
        TrackRole::Bass => (1.0, 1.0),
        TrackRole::Drums => (0.97, 1.03),
        TrackRole::MelodyGuide => (1.0, 1.0),
    }
}

pub(crate) fn render_pitched_note(
    voice: SynthVoice,
    pitch: u8,
    start: usize,
    end: usize,
    amp: f32,
    pan: (f32, f32),
    stereo: &mut [f32],
) {
    let (pan_l, pan_r) = pan;
    let total_frames = stereo.len() / 2;
    let sr = SAMPLE_RATE as usize;
    let sr_f = SAMPLE_RATE as f64;

    let (attack, release, sustain_decay) = match voice {
        SynthVoice::GrandPiano => (320usize, sr / 4, 1.6),
        SynthVoice::BrightPiano => (200, sr / 4, 1.8),
        SynthVoice::RhodesEp => (280, sr / 5, 1.3),
        SynthVoice::FmEp => (160, sr / 4, 1.9),
        SynthVoice::WarmOrgan => (480, sr / 10, 0.08),
        SynthVoice::SteelGuitar => (170, sr / 3, 2.7),
        SynthVoice::NylonGuitar => (220, sr / 3, 2.4),
        SynthVoice::CleanElectric => (240, sr / 3, 2.0),
        SynthVoice::StringEnsemble => (sr * 18 / 100, sr * 9 / 20, 0.14),
        SynthVoice::SlowStrings => (sr * 30 / 100, sr * 11 / 20, 0.10),
        SynthVoice::PizzicatoStrings => (120, sr / 5, 5.2),
        SynthVoice::WarmPad => (sr * 28 / 100, sr * 12 / 20, 0.08),
        SynthVoice::DreamPad => (sr * 24 / 100, sr * 12 / 20, 0.12),
        SynthVoice::ChoirPad => (sr * 26 / 100, sr * 10 / 20, 0.10),
        SynthVoice::OrchestralHarp => (130, sr * 7 / 10, 2.5),
        SynthVoice::Celesta => (100, sr / 2, 3.1),
        SynthVoice::Marimba => (80, sr / 6, 5.8),
        SynthVoice::FingerBass => (260, sr / 10, 2.0),
        SynthVoice::AcousticBass => (220, sr / 8, 3.2),
        SynthVoice::SynthBass => (160, sr / 12, 1.4),
        SynthVoice::SoloViolin => (sr * 9 / 100, sr / 5, 0.12),
        SynthVoice::Flute => (sr * 45 / 1000, sr / 7, 0.14),
        SynthVoice::Saxophone => (sr * 38 / 1000, sr / 8, 0.18),
        SynthVoice::SynthLead => (sr * 25 / 1000, sr / 6, 0.16),
    };

    let render_end = (end + release).min(total_frames);
    let freq = 440.0 * 2.0f64.powf((f64::from(pitch) - 69.0) / 12.0);
    let note_len = end.saturating_sub(start).max(1);
    let mut rng: u32 = 0x9e37_79b9 ^ (start as u32) ^ (u32::from(pitch) << 8);

    for f in start..render_end {
        let k = f - start;
        let t = k as f64 / sr_f;
        let env = if k < attack {
            k as f64 / attack.max(1) as f64
        } else if k < note_len {
            (-sustain_decay * (k - attack) as f64 / sr_f).exp()
        } else {
            let rel_k = (k - note_len) as f64;
            let base_e = (-sustain_decay * note_len.saturating_sub(attack) as f64 / sr_f).exp();
            base_e * (1.0 - rel_k / release.max(1) as f64).max(0.0)
        };
        let phase = TAU * freq * t;
        let sample = synth_sample(voice, freq, phase, t, &mut rng) * env;
        let out = sample as f32 * amp;
        stereo[f * 2] += out * pan_l;
        stereo[f * 2 + 1] += out * pan_r;
    }
}

fn synth_sample(voice: SynthVoice, freq: f64, phase: f64, t: f64, rng: &mut u32) -> f64 {
    match voice {
        SynthVoice::GrandPiano => {
            let h = (-4.2 * t).exp();
            let hammer = (-60.0 * t).exp() * 0.09;
            0.60 * phase.sin()
                + 0.24 * (2.0 * phase).sin() * h
                + 0.11 * (3.0 * phase).sin() * h * h
                + 0.05 * (4.0 * phase).sin() * h * h
                + hammer * (5.0 * phase).sin()
        }
        SynthVoice::BrightPiano => {
            let h = (-3.0 * t).exp();
            let hammer = (-48.0 * t).exp() * 0.13;
            0.50 * phase.sin()
                + 0.26 * (2.0 * phase).sin() * h
                + 0.15 * (3.0 * phase).sin() * h
                + 0.09 * (4.0 * phase).sin() * h * h
                + hammer * (6.0 * phase).sin()
        }
        SynthVoice::RhodesEp => {
            let trem = 0.88 + 0.12 * (TAU * 4.5 * t).sin();
            let tine = (-6.5 * t).exp();
            (0.66 * phase.sin()
                + 0.20 * (2.0 * phase).sin() * tine
                + 0.14 * (4.0 * phase).sin() * tine * tine)
                * trem
        }
        SynthVoice::FmEp => {
            let mod_idx = 1.6 * (-5.2 * t).exp() + 0.18;
            let modulator = (TAU * (freq * 3.0) * t).sin();
            0.78 * (phase + mod_idx * modulator).sin()
                + 0.18 * (2.0 * phase).sin() * (-4.0 * t).exp()
        }
        SynthVoice::WarmOrgan => {
            let leslie = 0.92 + 0.08 * (TAU * 5.6 * t).sin();
            (0.46 * phase.sin()
                + 0.26 * (2.0 * phase).sin()
                + 0.14 * (3.0 * phase).sin()
                + 0.08 * (4.0 * phase).sin()
                + 0.04 * (6.0 * phase).sin())
                * leslie
                * 0.82
        }
        SynthVoice::SteelGuitar => {
            let b1 = (-3.2 * t).exp();
            let b2 = (-7.0 * t).exp();
            0.54 * phase.sin()
                + 0.26 * (2.0 * phase).sin() * b1
                + 0.16 * (3.0 * phase).sin() * b2
                + 0.10 * (4.0 * phase).sin() * b2 * b2
                + 0.06 * (5.0 * phase).sin() * b2 * b2
        }
        SynthVoice::NylonGuitar => {
            let b1 = (-3.8 * t).exp();
            let b2 = (-9.0 * t).exp();
            0.68 * phase.sin() + 0.22 * (2.0 * phase).sin() * b1 + 0.08 * (3.0 * phase).sin() * b2
        }
        SynthVoice::CleanElectric => {
            let chorus = (TAU * (freq * 1.0025) * t).sin();
            let b = (-2.6 * t).exp();
            0.44 * phase.sin()
                + 0.22 * chorus
                + 0.22 * (2.0 * phase).sin() * b
                + 0.09 * (3.0 * phase).sin() * b * b
        }
        SynthVoice::StringEnsemble | SynthVoice::SlowStrings => {
            let p_lo = TAU * (freq * 0.9965) * t;
            let p_hi = TAU * (freq * 1.0035) * t;
            let voice_fn =
                |p: f64| 0.58 * p.sin() + 0.24 * (2.0 * p).sin() + 0.12 * (3.0 * p).sin();
            (voice_fn(phase) * 0.42 + voice_fn(p_lo) * 0.29 + voice_fn(p_hi) * 0.29) * 0.72
        }
        SynthVoice::PizzicatoStrings => {
            let body = (-10.0 * t).exp();
            (0.68 * phase.sin()
                + 0.24 * (2.0 * phase).sin() * body
                + 0.12 * (3.0 * phase).sin() * body)
                * 1.05
        }
        SynthVoice::WarmPad => {
            let lfo = 1.0 + 0.002 * (TAU * 0.7 * t).sin();
            let p1 = TAU * (freq * 0.995 * lfo) * t;
            let p2 = TAU * (freq * 1.005 * lfo) * t;
            (0.45 * phase.sin() + 0.28 * p1.sin() + 0.28 * p2.sin() + 0.14 * (2.0 * phase).sin())
                * 0.65
        }
        SynthVoice::DreamPad => {
            let shimmer = 0.5 + 0.5 * (TAU * 1.2 * t).sin();
            let p_oct = TAU * (freq * 2.002) * t;
            (0.55 * phase.sin()
                + 0.22 * (TAU * (freq * 0.997) * t).sin()
                + 0.18 * p_oct.sin() * (0.4 + 0.6 * shimmer)
                + 0.08 * (3.0 * phase).sin() * shimmer)
                * 0.68
        }
        SynthVoice::ChoirPad => {
            let vib = 1.0 + 0.003 * (TAU * 4.8 * t).sin();
            let pv = TAU * (freq * vib) * t;
            // Warm "aah" vowel formant emphasis around 2nd & 3rd partials
            (0.52 * pv.sin()
                + 0.30 * (2.0 * pv).sin()
                + 0.16 * (3.0 * pv).sin()
                + 0.05 * (4.0 * pv).sin())
                * 0.70
        }
        SynthVoice::OrchestralHarp => {
            let d = (-3.6 * t).exp();
            0.62 * phase.sin()
                + 0.24 * (2.0 * phase).sin() * d
                + 0.11 * (3.0 * phase).sin() * d * d
                + 0.05 * (4.0 * phase).sin() * (-8.0 * t).exp()
        }
        SynthVoice::Celesta => {
            let bell = (-5.0 * t).exp();
            0.66 * phase.sin()
                + 0.22 * (TAU * (freq * 2.756) * t).sin() * bell
                + 0.10 * (TAU * (freq * 5.404) * t).sin() * bell * bell
        }
        SynthVoice::Marimba => {
            let wood = (-16.0 * t).exp();
            (0.76 * phase.sin() + 0.24 * (4.0 * phase).sin() * wood) * 1.05
        }
        SynthVoice::FingerBass => {
            0.72 * phase.sin()
                + 0.24 * (2.0 * phase).sin()
                + 0.08 * (3.0 * phase).sin() * (-5.0 * t).exp()
        }
        SynthVoice::AcousticBass => {
            let woody = (-9.0 * t).exp();
            (0.78 * phase.sin()
                + 0.20 * (2.0 * phase).sin() * woody
                + 0.08 * (3.0 * phase).sin() * woody)
                * 1.08
        }
        SynthVoice::SynthBass => {
            let filt = (-3.5 * t).exp();
            0.62 * phase.sin()
                + 0.26 * (2.0 * phase).sin() * (0.4 + 0.6 * filt)
                + 0.14 * (3.0 * phase).sin() * filt
                + 0.08 * (4.0 * phase).sin() * filt * filt
        }
        SynthVoice::SoloViolin => {
            let vib_d = (t / 0.18).clamp(0.0, 1.0) * 0.0065;
            let vib = 1.0 + vib_d * (TAU * 5.8 * t).sin();
            let pv = TAU * (freq * vib) * t;
            (0.46 * pv.sin()
                + 0.28 * (2.0 * pv).sin()
                + 0.16 * (3.0 * pv).sin()
                + 0.08 * (4.0 * pv).sin()
                + 0.04 * (5.0 * pv).sin())
                * 0.90
        }
        SynthVoice::Flute => {
            *rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (f64::from(*rng >> 16) / 32768.0) - 1.0;
            let vib_d = (t / 0.22).clamp(0.0, 1.0) * 0.0055;
            let vib = 1.0 + vib_d * (TAU * 5.2 * t).sin();
            let pv = TAU * (freq * vib) * t;
            (0.76 * pv.sin() + 0.16 * (2.0 * pv).sin() + 0.05 * (3.0 * pv).sin() + 0.03 * noise)
                * 0.92
        }
        SynthVoice::Saxophone => {
            *rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let breath = ((f64::from(*rng >> 16) / 32768.0) - 1.0) * (-6.0 * t).exp() * 0.04;
            let vib_d = (t / 0.20).clamp(0.0, 1.0) * 0.006;
            let vib = 1.0 + vib_d * (TAU * 5.0 * t).sin();
            let pv = TAU * (freq * vib) * t;
            // Warm reed odd-harmonic emphasis
            (0.52 * pv.sin()
                + 0.18 * (2.0 * pv).sin()
                + 0.22 * (3.0 * pv).sin()
                + 0.07 * (4.0 * pv).sin()
                + 0.08 * (5.0 * pv).sin()
                + breath)
                * 0.88
        }
        SynthVoice::SynthLead => {
            let vib_d = (t / 0.25).clamp(0.0, 1.0) * 0.004;
            let vib = 1.0 + vib_d * (TAU * 5.4 * t).sin();
            let p1 = TAU * (freq * vib) * t;
            let p2 = TAU * (freq * vib * 1.003) * t;
            (0.48 * p1.sin() + 0.26 * p2.sin() + 0.18 * (2.0 * p1).sin() + 0.09 * (3.0 * p1).sin())
                * 0.86
        }
    }
}

/// Render drum kit hits with distinct acoustic (`PopKit`), soft (`SoftBrushKit`), and `ElectronicKit` character.
pub(crate) fn render_drum_hit(
    kit: TrackTimbre,
    pitch: u8,
    start: usize,
    amp: f32,
    pan: (f32, f32),
    stereo: &mut [f32],
) {
    let (pan_l, pan_r) = pan;
    let total_frames = stereo.len() / 2;
    let is_elec = kit == TrackTimbre::ElectronicKit;
    let is_brush = kit == TrackTimbre::SoftBrushKit;
    let max_len = match pitch {
        46 | 51 => SAMPLE_RATE as usize / 3, // Open hat / ride cymbal shimmer
        36 if is_elec => SAMPLE_RATE as usize / 4,
        _ => SAMPLE_RATE as usize / 6,
    };
    let len = max_len.min(total_frames.saturating_sub(start));
    let mut rng: u32 = 0x1234_5678 ^ (start as u32) ^ (u32::from(pitch) << 16);
    let mut prev_noise = 0.0f32;

    for k in 0..len {
        let t = k as f64 / SAMPLE_RATE as f64;
        rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let white = ((rng >> 16) as f32 / 32768.0) - 1.0;
        let hp_noise = white - 0.72 * prev_noise;
        prev_noise = white;

        let s = match pitch {
            36 => {
                // Kick: deep 808 for Electronic, softer thump for Brush, punchy for Pop
                let (f_low, f_drop, decay) = if is_elec {
                    (42.0, 90.0, 10.0)
                } else if is_brush {
                    (54.0, 52.0, 20.0)
                } else {
                    (48.0, 72.0, 16.0)
                };
                let f_inst = f_low + f_drop * (-28.0 * t).exp();
                let env = (-decay * t).exp();
                (env * (TAU * f_inst * t).sin()) as f32 * if is_brush { 1.15 } else { 1.4 }
            }
            37 => {
                // Cross-stick / Rimshot: crisp wooden click
                let env = (-55.0 * t).exp();
                let tone = (TAU * 920.0 * t).sin() * 0.65 + (TAU * 1680.0 * t).sin() * 0.35;
                (env * tone) as f32 * 0.9 + hp_noise * (-80.0 * t).exp() as f32 * 0.25
            }
            39 => {
                // Handclap: layered micro-bursts
                let b1 = (-42.0 * t).exp();
                let b2 = if t > 0.011 {
                    (-38.0 * (t - 0.011)).exp()
                } else {
                    0.0
                };
                let b3 = if t > 0.022 {
                    (-28.0 * (t - 0.022)).exp()
                } else {
                    0.0
                };
                hp_noise * ((b1 + 0.8 * b2 + 0.7 * b3) as f32) * 0.55
            }
            38 => {
                // Snare (brush swish vs electronic vs acoustic pop)
                if is_brush {
                    let body = (-28.0 * t).exp() * (TAU * 175.0 * t).sin();
                    let swish = (-18.0 * t).exp() as f32 * hp_noise;
                    body as f32 * 0.25 + swish * 0.48
                } else {
                    let body_hz = if is_elec { 210.0 } else { 190.0 };
                    let body = (-22.0 * t).exp() * (TAU * body_hz * t).sin();
                    let burst = (-30.0 * t).exp() as f32 * hp_noise;
                    (body as f32 * 0.42 + burst * 0.55) * 1.05
                }
            }
            42 => {
                // Closed hi-hat
                let decay = if is_elec { 85.0 } else { 65.0 };
                hp_noise * (-decay * t).exp() as f32 * 0.44
            }
            46 => {
                // Open hi-hat
                hp_noise * (-14.0 * t).exp() as f32 * 0.42
            }
            51 => {
                // Ride cymbal: metallic shimmer + soft air
                let ping = (-22.0 * t).exp() * (TAU * 3120.0 * t).sin() * 0.22;
                let wash = (-9.0 * t).exp() as f32 * hp_noise * 0.30;
                ping as f32 + wash
            }
            _ => {
                // Mid tom
                let f_inst = 95.0 + 45.0 * (-18.0 * t).exp();
                ((-14.0 * t).exp() * (TAU * f_inst * t).sin()) as f32
            }
        };
        stereo[(start + k) * 2] += s * amp * pan_l;
        stereo[(start + k) * 2 + 1] += s * amp * pan_r;
    }
}
