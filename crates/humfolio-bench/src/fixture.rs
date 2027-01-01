//! Procedural, monophonic test signals with independent frame and score labels.
use humfolio_core::{Meter, ScoreNote, SAMPLE_RATE};
use humfolio_infer::EvalNote;
use serde::Deserialize;
use std::f64::consts::TAU;

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub id: String,
    pub pitches: Vec<u8>,
    pub step: Option<u32>,
    pub beats: Option<u32>,
    #[serde(default)]
    pub pickup: u32,
    pub gain: Option<f64>,
    #[serde(default)]
    pub hum: f64,
    #[serde(default)]
    pub glide: f64,
    #[serde(default)]
    pub harmonic: f64,
    #[serde(default)]
    pub vibrato: f64,
    #[serde(default)]
    pub drift: i32,
}

pub struct Fixture {
    pub wav: Vec<u8>,
    pub notes: Vec<EvalNote>,
    pub score: Vec<ScoreNote>,
    pub meter: Meter,
    pub downbeat: u64,
    pub pickup: u64,
}

pub const LEAD: u64 = 7200;

impl Case {
    pub fn generate(&self, seconds: u32) -> Fixture {
        let frames = seconds * 48000;
        let size = frames * 2;
        let mut wav = Vec::with_capacity(size as usize + 44);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(size + 36).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        for x in [16_u32, 0x10001, 48000, 96000, 0x100002] {
            wav.extend_from_slice(&x.to_le_bytes());
        }
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&size.to_le_bytes());
        let mut signal = vec![0.; frames as usize];
        let mut notes = Vec::new();
        let mut score = Vec::new();
        let mut start = LEAD;
        let beat = self.step.unwrap_or(24000);
        let bar = self.beats.unwrap_or(4);
        let sr = SAMPLE_RATE as f64;
        let pickup = u64::from(self.pickup);
        let ticks = if beat < 16000 { 240 } else { 480 };
        let mut downbeat = LEAD;
        for (i, &pitch) in self.pitches.iter().cycle().enumerate() {
            let step = u64::from(beat)
                .saturating_add_signed(i as i64 * i64::from(self.drift))
                .max(6000);
            let end = start + step - 1440;
            if end > u64::from(frames) {
                break;
            }
            if i as u64 == pickup {
                downbeat = start;
            }
            let accent = (i as u64 * ticks + u64::from(bar) * 480 - pickup * ticks)
                .is_multiple_of(u64::from(bar) * 480);
            let gain = self.gain.unwrap_or(0.23) * if accent { 1.0 } else { 0.68 };
            let mut phase: f64 = 0.;
            for f in start..end {
                let t = (f - start) as f64 / sr;
                let midi = f64::from(pitch) + self.vibrato * (TAU * 5.8 * t).sin()
                    - self.glide * (1. - t / 0.11).max(0.);
                phase += TAU * 440. * 2_f64.powf((midi - 69.) / 12.) / sr;
                let env = ((f - start).min(end - f) as f64 / 360.).min(1.);
                signal[f as usize] = env
                    * gain
                    * (phase.sin()
                        + self.harmonic * ((2. * phase).sin() + 0.30 * (3. * phase).sin()));
            }
            notes.push(EvalNote {
                onset_sec: start as f64 / sr,
                offset_sec: end as f64 / sr,
                midi_pitch: f64::from(pitch),
            });
            score.push(ScoreNote {
                event_id: i.to_string(),
                pitch,
                onset_tick: i as u64 * ticks,
                duration_tick: ticks,
                source_event_ids: vec![],
                source_frame_range: None,
                spelling_override: None,
                confirmed_doubt: false,
                doubt_reasons: vec![],
            });
            start += step;
        }
        for (i, x) in signal.into_iter().enumerate() {
            let sample = x + 0.09 * (TAU * self.hum * i as f64 / sr).sin();
            wav.extend_from_slice(&((sample.clamp(-1., 1.) * 32767.).round() as i16).to_le_bytes());
        }
        Fixture {
            wav,
            notes,
            score,
            meter: if bar == 3 {
                Meter::ThreeFour
            } else {
                Meter::FourFour
            },
            downbeat,
            pickup: pickup * ticks,
        }
    }
}
