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
        TrackRole::Piano => (0.90, 1.10),
        TrackRole::Keyboard => (1.14, 0.86),
        TrackRole::Guitar => (1.20, 0.80),
        TrackRole::Strings => (0.86, 1.14),
        TrackRole::Pad => (1.06, 0.94),
        TrackRole::Pluck => (0.80, 1.20),
        TrackRole::Bass => (1.0, 1.0),
        TrackRole::Drums => (0.96, 1.04),
        TrackRole::MelodyGuide => (1.0, 1.0),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "voice renderer takes independent pitch, frame bounds, amplitude, velocity brightness, pan, and output slice"
)]
pub(crate) fn render_pitched_note(
    voice: SynthVoice,
    pitch: u8,
    start: usize,
    end: usize,
    amp: f32,
    vel_norm: f32,
    pan: (f32, f32),
    stereo: &mut [f32],
) {
    let (pan_l, pan_r) = pan;
    let total_frames = stereo.len() / 2;
    let sr = SAMPLE_RATE as usize;
    let sr_f = SAMPLE_RATE as f64;
    let brightness = (0.55 + 0.55 * f64::from(vel_norm)).clamp(0.45, 1.15);

    let pitch_norm = ((f64::from(pitch) - 36.0) / 48.0).clamp(0.0, 1.0);
    let (attack, release, sustain_decay) = match voice {
        SynthVoice::GrandPiano => (180usize, sr / 3, 0.95 + 1.35 * pitch_norm),
        SynthVoice::BrightPiano => (140, sr / 3, 1.05 + 1.45 * pitch_norm),
        SynthVoice::RhodesEp => (240, sr / 4, 1.1 + 0.5 * pitch_norm),
        SynthVoice::FmEp => (150, sr / 4, 1.6 + 0.6 * pitch_norm),
        SynthVoice::WarmOrgan => (480, sr / 10, 0.08),
        SynthVoice::SteelGuitar => (140, sr / 3, 2.2 + 0.8 * pitch_norm),
        SynthVoice::NylonGuitar => (180, sr / 3, 2.0 + 0.7 * pitch_norm),
        SynthVoice::CleanElectric => (200, sr / 3, 1.7 + 0.6 * pitch_norm),
        SynthVoice::StringEnsemble => (sr * 18 / 100, sr * 9 / 20, 0.14),
        SynthVoice::SlowStrings => (sr * 30 / 100, sr * 11 / 20, 0.10),
        SynthVoice::PizzicatoStrings => (120, sr / 5, 5.2),
        SynthVoice::WarmPad => (sr * 28 / 100, sr * 12 / 20, 0.08),
        SynthVoice::DreamPad => (sr * 24 / 100, sr * 12 / 20, 0.12),
        SynthVoice::ChoirPad => (sr * 26 / 100, sr * 10 / 20, 0.10),
        SynthVoice::OrchestralHarp => (130, sr * 7 / 10, 2.5),
        SynthVoice::Celesta => (100, sr / 2, 3.1),
        SynthVoice::Marimba => (80, sr / 6, 5.8),
        SynthVoice::FingerBass => (240, sr / 10, 1.8),
        SynthVoice::AcousticBass => (200, sr / 8, 2.8),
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
            let x = k as f64 / attack.max(1) as f64;
            x * (2.0 - x)
        } else if k < note_len {
            let dt = (k - attack) as f64 / sr_f;
            // Two-stage acoustic decay: crisp initial prompt sound settling into warm sustain
            if matches!(voice, SynthVoice::GrandPiano | SynthVoice::BrightPiano) {
                0.38 * (-sustain_decay * 2.6 * dt).exp() + 0.62 * (-sustain_decay * 0.72 * dt).exp()
            } else {
                (-sustain_decay * dt).exp()
            }
        } else {
            let rel_k = (k - note_len) as f64;
            let dt = note_len.saturating_sub(attack) as f64 / sr_f;
            let base_e = if matches!(voice, SynthVoice::GrandPiano | SynthVoice::BrightPiano) {
                0.38 * (-sustain_decay * 2.6 * dt).exp() + 0.62 * (-sustain_decay * 0.72 * dt).exp()
            } else {
                (-sustain_decay * dt).exp()
            };
            let rel_frac = (1.0 - rel_k / release.max(1) as f64).max(0.0);
            base_e * rel_frac * rel_frac
        };
        let phase = TAU * freq * t;
        let sample = synth_sample(voice, freq, pitch_norm, phase, t, brightness, &mut rng) * env;
        let out = sample as f32 * amp;
        stereo[f * 2] += out * pan_l;
        stereo[f * 2 + 1] += out * pan_r;
    }
}

fn piano_sample(freq: f64, pitch_norm: f64, t: f64, b_scale: f64, rng: &mut u32) -> f64 {
    // Real piano soundboards radiate harmonics 2..6 strongly in the bass/baritone range
    // while upper octaves are fundamental-dominant with brisk harmonic roll-off.
    let low_richness = 1.0 - pitch_norm;
    let inharm = 0.00018 + 0.00032 * pitch_norm;
    let weights: [f64; 7] = [
        0.24 + 0.28 * pitch_norm,
        0.34 - 0.06 * pitch_norm,
        0.22 * (0.45 + 0.75 * low_richness),
        0.14 * (0.30 + 0.90 * low_richness),
        0.085 * (0.20 + 0.95 * low_richness),
        0.050 * (0.12 + 1.00 * low_richness),
        0.028 * (0.05 + 1.00 * low_richness),
    ];
    let mut sum = 0.0;
    for (idx, &w) in weights.iter().enumerate() {
        let n = (idx + 1) as f64;
        let f_n = freq * n * (1.0 + 0.5 * inharm * n * n);
        if f_n > 7_500.0 {
            break;
        }
        let decay = if idx == 0 {
            1.0
        } else {
            (-(1.1 + 1.05 * n * (0.7 + 0.6 * pitch_norm)) * t).exp() * b_scale
        };
        let p = TAU * f_n * t;
        let s = if idx < 2 {
            // Subtle trichord unison warmth on fundamental & 2nd partial
            0.70 * p.sin() + 0.30 * (TAU * (f_n * 1.00055) * t).sin()
        } else {
            p.sin()
        };
        sum += w * decay * s;
    }
    // Brief felt hammer attack thump (< 15 ms) for crisp note articulation
    if t < 0.04 {
        *rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = (f64::from(*rng >> 16) / 32768.0) - 1.0;
        let hammer_env = (-95.0 * t).exp() * 0.075 * b_scale;
        sum += hammer_env * (0.65 * noise + 0.35 * (TAU * (freq * 3.1 + 220.0) * t).sin());
    }
    sum * 1.12
}

fn synth_sample(
    voice: SynthVoice,
    freq: f64,
    pitch_norm: f64,
    phase: f64,
    t: f64,
    brightness: f64,
    rng: &mut u32,
) -> f64 {
    match voice {
        SynthVoice::GrandPiano => piano_sample(freq, pitch_norm, t, brightness, rng),
        SynthVoice::BrightPiano => piano_sample(freq, pitch_norm, t, brightness * 1.18, rng),
        SynthVoice::RhodesEp => {
            let trem = 0.85 + 0.15 * (TAU * 4.5 * t).sin();
            let tine = (-5.8 * t).exp();
            let bell = (-14.0 * t).exp() * brightness;
            (0.62 * phase.sin()
                + 0.20 * (2.0 * phase).sin() * tine * brightness
                + 0.13 * (4.0 * phase).sin() * tine * tine * brightness
                + 0.08 * (7.0 * phase).sin() * bell)
                * trem
        }
        SynthVoice::FmEp => {
            let mod_idx = (1.6 * (-5.2 * t).exp() + 0.18) * brightness;
            let modulator = (TAU * (freq * 3.0) * t).sin();
            0.78 * (phase + mod_idx * modulator).sin()
                + 0.18 * (2.0 * phase).sin() * (-4.0 * t).exp() * brightness
        }
        SynthVoice::WarmOrgan => {
            let leslie = 0.92 + 0.08 * (TAU * 5.6 * t).sin();
            (0.46 * phase.sin()
                + 0.26 * (2.0 * phase).sin()
                + 0.14 * (3.0 * phase).sin() * brightness
                + 0.08 * (4.0 * phase).sin() * brightness
                + 0.04 * (6.0 * phase).sin() * brightness)
                * leslie
                * 0.82
        }
        SynthVoice::SteelGuitar => {
            let b1 = (-2.6 * t).exp();
            let b2 = (-5.8 * t).exp();
            let pick = if t < 0.02 {
                *rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let n = (f64::from(*rng >> 16) / 32768.0) - 1.0;
                (-110.0 * t).exp() * 0.06 * brightness * n
            } else {
                0.0
            };
            (0.46 * phase.sin()
                + 0.30 * (2.0 * phase).sin() * b1 * brightness
                + 0.18 * (3.0 * phase).sin() * b2 * brightness
                + 0.11 * (4.0 * phase).sin() * b2 * b2 * brightness
                + 0.06 * (5.0 * phase).sin() * b2 * b2 * brightness
                + pick)
                * 1.25
        }
        SynthVoice::NylonGuitar => {
            let b1 = (-3.8 * t).exp();
            let b2 = (-9.0 * t).exp();
            0.68 * phase.sin()
                + 0.22 * (2.0 * phase).sin() * b1 * brightness
                + 0.08 * (3.0 * phase).sin() * b2 * brightness
        }
        SynthVoice::CleanElectric => {
            let chorus = (TAU * (freq * 1.0025) * t).sin();
            let b = (-2.6 * t).exp();
            0.44 * phase.sin()
                + 0.22 * chorus
                + 0.22 * (2.0 * phase).sin() * b * brightness
                + 0.09 * (3.0 * phase).sin() * b * b * brightness
        }
        SynthVoice::StringEnsemble | SynthVoice::SlowStrings => {
            let p_lo = TAU * (freq * 0.9965) * t;
            let p_hi = TAU * (freq * 1.0035) * t;
            let voice_fn = |p: f64| {
                0.58 * p.sin()
                    + 0.24 * (2.0 * p).sin() * brightness
                    + 0.12 * (3.0 * p).sin() * brightness
            };
            (voice_fn(phase) * 0.42 + voice_fn(p_lo) * 0.29 + voice_fn(p_hi) * 0.29) * 0.72
        }
        SynthVoice::PizzicatoStrings => {
            let body = (-10.0 * t).exp();
            (0.68 * phase.sin()
                + 0.24 * (2.0 * phase).sin() * body * brightness
                + 0.12 * (3.0 * phase).sin() * body * brightness)
                * 1.05
        }
        SynthVoice::WarmPad => {
            let lfo = 1.0 + 0.002 * (TAU * 0.7 * t).sin();
            let p1 = TAU * (freq * 0.995 * lfo) * t;
            let p2 = TAU * (freq * 1.005 * lfo) * t;
            (0.45 * phase.sin()
                + 0.28 * p1.sin()
                + 0.28 * p2.sin()
                + 0.14 * (2.0 * phase).sin() * brightness)
                * 0.65
        }
        SynthVoice::DreamPad => {
            let shimmer = 0.5 + 0.5 * (TAU * 1.2 * t).sin();
            let p_oct = TAU * (freq * 2.002) * t;
            (0.55 * phase.sin()
                + 0.22 * (TAU * (freq * 0.997) * t).sin()
                + 0.18 * p_oct.sin() * (0.4 + 0.6 * shimmer) * brightness
                + 0.08 * (3.0 * phase).sin() * shimmer * brightness)
                * 0.68
        }
        SynthVoice::ChoirPad => {
            let vib = 1.0 + 0.003 * (TAU * 4.8 * t).sin();
            let pv = TAU * (freq * vib) * t;
            (0.52 * pv.sin()
                + 0.30 * (2.0 * pv).sin() * brightness
                + 0.16 * (3.0 * pv).sin() * brightness
                + 0.05 * (4.0 * pv).sin() * brightness)
                * 0.70
        }
        SynthVoice::OrchestralHarp => {
            let d = (-3.6 * t).exp();
            0.62 * phase.sin()
                + 0.24 * (2.0 * phase).sin() * d * brightness
                + 0.11 * (3.0 * phase).sin() * d * d * brightness
                + 0.05 * (4.0 * phase).sin() * (-8.0 * t).exp() * brightness
        }
        SynthVoice::Celesta => {
            let bell = (-5.0 * t).exp();
            0.66 * phase.sin()
                + 0.22 * (TAU * (freq * 2.756) * t).sin() * bell * brightness
                + 0.10 * (TAU * (freq * 5.404) * t).sin() * bell * bell * brightness
        }
        SynthVoice::Marimba => {
            let wood = (-16.0 * t).exp();
            (0.76 * phase.sin() + 0.24 * (4.0 * phase).sin() * wood * brightness) * 1.05
        }
        SynthVoice::FingerBass => {
            0.72 * phase.sin()
                + 0.24 * (2.0 * phase).sin() * brightness
                + 0.08 * (3.0 * phase).sin() * (-5.0 * t).exp() * brightness
        }
        SynthVoice::AcousticBass => {
            let woody = (-9.0 * t).exp();
            (0.78 * phase.sin()
                + 0.20 * (2.0 * phase).sin() * woody * brightness
                + 0.08 * (3.0 * phase).sin() * woody * brightness)
                * 1.08
        }
        SynthVoice::SynthBass => {
            let filt = (-4.2 * t).exp() * brightness;
            let sub = (0.5 * phase).sin() * 0.22;
            sub + 0.54 * phase.sin()
                + 0.28 * (2.0 * phase).sin() * (0.35 + 0.65 * filt)
                + 0.16 * (3.0 * phase).sin() * filt
                + 0.10 * (4.0 * phase).sin() * filt * filt
        }
        SynthVoice::SoloViolin => {
            let vib_d = (t / 0.18).clamp(0.0, 1.0) * 0.0065;
            let vib = 1.0 + vib_d * (TAU * 5.8 * t).sin();
            let pv = TAU * (freq * vib) * t;
            (0.46 * pv.sin()
                + 0.28 * (2.0 * pv).sin() * brightness
                + 0.16 * (3.0 * pv).sin() * brightness
                + 0.08 * (4.0 * pv).sin() * brightness
                + 0.04 * (5.0 * pv).sin() * brightness)
                * 0.90
        }
        SynthVoice::Flute => {
            *rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (f64::from(*rng >> 16) / 32768.0) - 1.0;
            let vib_d = (t / 0.22).clamp(0.0, 1.0) * 0.0055;
            let vib = 1.0 + vib_d * (TAU * 5.2 * t).sin();
            let pv = TAU * (freq * vib) * t;
            (0.76 * pv.sin()
                + 0.16 * (2.0 * pv).sin() * brightness
                + 0.05 * (3.0 * pv).sin() * brightness
                + 0.03 * noise)
                * 0.92
        }
        SynthVoice::Saxophone => {
            *rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let breath = ((f64::from(*rng >> 16) / 32768.0) - 1.0) * (-6.0 * t).exp() * 0.04;
            let vib_d = (t / 0.20).clamp(0.0, 1.0) * 0.006;
            let vib = 1.0 + vib_d * (TAU * 5.0 * t).sin();
            let pv = TAU * (freq * vib) * t;
            (0.52 * pv.sin()
                + 0.18 * (2.0 * pv).sin() * brightness
                + 0.22 * (3.0 * pv).sin() * brightness
                + 0.07 * (4.0 * pv).sin() * brightness
                + 0.08 * (5.0 * pv).sin() * brightness
                + breath)
                * 0.88
        }
        SynthVoice::SynthLead => {
            let vib_d = (t / 0.25).clamp(0.0, 1.0) * 0.004;
            let vib = 1.0 + vib_d * (TAU * 5.4 * t).sin();
            let p1 = TAU * (freq * vib) * t;
            let p2 = TAU * (freq * vib * 1.003) * t;
            (0.48 * p1.sin()
                + 0.26 * p2.sin()
                + 0.18 * (2.0 * p1).sin() * brightness
                + 0.09 * (3.0 * p1).sin() * brightness)
                * 0.86
        }
    }
}

/// Render drum kit hits with distinct acoustic (`PopKit`), soft (`SoftBrushKit`), and `ElectronicKit` character,
/// including expanded kit pieces (pedal HH, low/high toms, crash cymbal, shaker) and stereo kit placement.
pub(crate) fn render_drum_hit(
    kit: TrackTimbre,
    pitch: u8,
    start: usize,
    amp: f32,
    pan: (f32, f32),
    stereo: &mut [f32],
) {
    let (piece_l, piece_r) = match pitch {
        42 | 44 | 46 | 54 => (0.86f32, 1.14f32), // hats / shaker slightly right
        50 => (1.16, 0.84),                      // high tom left
        47 => (1.02, 0.98),                      // mid tom center-left
        45 => (0.82, 1.18),                      // low tom right
        49 => (1.08, 0.94),                      // crash gentle left-center
        51 => (0.90, 1.10),                      // ride gentle right
        _ => (1.0, 1.0),                         // kick / snare / rim / clap centered
    };
    let pan_l = pan.0 * piece_l;
    let pan_r = pan.1 * piece_r;
    let total_frames = stereo.len() / 2;
    let is_elec = kit == TrackTimbre::ElectronicKit;
    let is_brush = kit == TrackTimbre::SoftBrushKit;
    let max_len = match pitch {
        49 => SAMPLE_RATE as usize,          // Crash cymbal wash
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
                let env = (-55.0 * t).exp();
                let tone = (TAU * 920.0 * t).sin() * 0.65 + (TAU * 1680.0 * t).sin() * 0.35;
                (env * tone) as f32 * 0.9 + hp_noise * (-80.0 * t).exp() as f32 * 0.25
            }
            39 => {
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
                let decay = if is_elec { 85.0 } else { 65.0 };
                hp_noise * (-decay * t).exp() as f32 * 0.44
            }
            44 => {
                // Pedal hi-hat: crisp tight chick
                let chick = hp_noise * (-95.0 * t).exp() as f32 * 0.46;
                let ping = ((-70.0 * t).exp() * (TAU * 2600.0 * t).sin() * 0.14) as f32;
                chick + ping
            }
            45 => {
                // Low tom
                let f_inst = 72.0 + 42.0 * (-18.0 * t).exp();
                ((-13.0 * t).exp() * (TAU * f_inst * t).sin()) as f32
            }
            46 => hp_noise * (-14.0 * t).exp() as f32 * 0.42,
            49 => {
                // Crash cymbal: shimmering metallic partials + high-passed wash
                let env = (-3.8 * t).exp();
                let wash = hp_noise * env as f32 * 0.24;
                let ring = ((TAU * 3180.0 * t).sin() * 0.45
                    + (TAU * 4620.0 * t).sin() * 0.35
                    + (TAU * 6130.0 * t).sin() * 0.20)
                    * (-5.2 * t).exp();
                (wash + ring as f32 * 0.12) * 0.85
            }
            50 => {
                // High tom
                let f_inst = 132.0 + 55.0 * (-20.0 * t).exp();
                ((-16.0 * t).exp() * (TAU * f_inst * t).sin()) as f32
            }
            51 => {
                let ping = (-22.0 * t).exp() * (TAU * 3120.0 * t).sin() * 0.22;
                let wash = (-9.0 * t).exp() as f32 * hp_noise * 0.30;
                ping as f32 + wash
            }
            54 => {
                // Tambourine / Shaker
                let env = (-42.0 * t).exp();
                let air = hp_noise * env as f32 * 0.38;
                let jingle = ((-55.0 * t).exp() * (TAU * 6400.0 * t).sin() * 0.08) as f32;
                air + jingle
            }
            _ => {
                let f_inst = 95.0 + 45.0 * (-18.0 * t).exp();
                ((-14.0 * t).exp() * (TAU * f_inst * t).sin()) as f32
            }
        };
        stereo[(start + k) * 2] += s * amp * pan_l;
        stereo[(start + k) * 2 + 1] += s * amp * pan_r;
    }
}

/// Deterministic lightweight 2-comb stereo Schroeder studio room tank with one-pole LP damping.
pub(crate) fn apply_stereo_room(role: TrackRole, stereo: &mut [f32]) {
    let wet = match role {
        TrackRole::Bass => 0.0f32,
        TrackRole::Drums => 0.08,
        TrackRole::Keyboard | TrackRole::Guitar => 0.14,
        TrackRole::Piano | TrackRole::MelodyGuide => 0.17,
        TrackRole::Pluck => 0.21,
        TrackRole::Strings | TrackRole::Pad => 0.25,
    };
    if wet <= 0.0 || stereo.len() < 4 {
        return;
    }
    let dry = 1.0 - wet * 0.35;
    let feedback = 0.40f32;
    let cross = 0.15f32;

    let mut l1 = vec![0.0f32; 1307];
    let mut l2 = vec![0.0f32; 1987];
    let mut r1 = vec![0.0f32; 1451];
    let mut r2 = vec![0.0f32; 2113];
    let mut ap_l = vec![0.0f32; 227];
    let mut ap_r = vec![0.0f32; 347];
    let (mut i_l1, mut i_l2, mut i_r1, mut i_r2) = (0usize, 0usize, 0usize, 0usize);
    let (mut i_apl, mut i_apr) = (0usize, 0usize);
    let (mut lp_l1, mut lp_l2, mut lp_r1, mut lp_r2) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);

    let frames = stereo.len() / 2;
    for f in 0..frames {
        let in_l = stereo[f * 2];
        let in_r = stereo[f * 2 + 1];

        let d_l1 = l1[i_l1];
        let d_l2 = l2[i_l2];
        let d_r1 = r1[i_r1];
        let d_r2 = r2[i_r2];

        lp_l1 = 0.66 * lp_l1 + 0.34 * d_l1;
        lp_l2 = 0.66 * lp_l2 + 0.34 * d_l2;
        lp_r1 = 0.66 * lp_r1 + 0.34 * d_r1;
        lp_r2 = 0.66 * lp_r2 + 0.34 * d_r2;

        let raw_l = 0.5 * (lp_l1 + lp_l2);
        let raw_r = 0.5 * (lp_r1 + lp_r2);

        // 1-stage Schroeder allpass diffusion smooths comb resonances into a warm room tail
        let z_l = ap_l[i_apl];
        let wet_l = -0.5 * raw_l + z_l;
        ap_l[i_apl] = raw_l + 0.5 * wet_l;
        let z_r = ap_r[i_apr];
        let wet_r = -0.5 * raw_r + z_r;
        ap_r[i_apr] = raw_r + 0.5 * wet_r;

        l1[i_l1] = in_l + feedback * (lp_l1 + cross * lp_r1);
        l2[i_l2] = in_l + feedback * (lp_l2 + cross * lp_r2);
        r1[i_r1] = in_r + feedback * (lp_r1 + cross * lp_l1);
        r2[i_r2] = in_r + feedback * (lp_r2 + cross * lp_l2);

        i_l1 = (i_l1 + 1) % l1.len();
        i_l2 = (i_l2 + 1) % l2.len();
        i_r1 = (i_r1 + 1) % r1.len();
        i_r2 = (i_r2 + 1) % r2.len();
        i_apl = (i_apl + 1) % ap_l.len();
        i_apr = (i_apr + 1) % ap_r.len();

        let out_l = in_l * dry + wet_l * wet;
        let out_r = in_r * dry + wet_r * wet;
        stereo[f * 2] = if out_l.is_finite() { out_l } else { in_l };
        stereo[f * 2 + 1] = if out_r.is_finite() { out_r } else { in_r };
    }
}
