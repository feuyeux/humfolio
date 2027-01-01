//! Hann-windowed spectral features on the same time axis as the YIN track.
//! Use one scalar plan and scratch buffer for the entire take.
use rustfft::{num_complex::Complex32, Fft, FftPlannerScalar};
use std::sync::Arc;

use crate::pyin::{FS, WIN};

const SIZE: usize = 1024;
const BINS: usize = 192; // up to 3 kHz after the vocal bandpass

pub(super) struct Spectrum {
    fft: Arc<dyn Fft<f32>>,
    scratch: Vec<Complex32>,
    window: [f32; WIN],
    buffer: [Complex32; SIZE],
    magnitudes: [f32; BINS],
}

impl Spectrum {
    pub fn new() -> Self {
        let fft = FftPlannerScalar::<f32>::new().plan_fft_forward(SIZE);
        Self {
            scratch: vec![Complex32::default(); fft.get_inplace_scratch_len()],
            fft,
            window: std::array::from_fn(|i| {
                0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / (WIN - 1) as f32).cos()
            }),
            buffer: [Complex32::default(); SIZE],
            magnitudes: [0.0; BINS],
        }
    }

    /// Positive spectral flux after unit-energy normalization. Changes in
    /// level alone cannot simulate a consonant or a fresh vowel attack.
    pub fn observe(&mut self, samples: &[f32]) -> f32 {
        for ((bin, &sample), weight) in self.buffer.iter_mut().zip(samples).zip(&self.window) {
            *bin = Complex32::new(sample * weight, 0.0);
        }
        self.buffer[WIN..].fill(Complex32::default());
        self.fft
            .process_with_scratch(&mut self.buffer, &mut self.scratch);
        let power: f32 = self.buffer[..BINS].iter().map(Complex32::norm_sqr).sum();
        let gain = 1.0 / power.sqrt().max(1e-6);
        let mut growth = 0.0;
        for (last, bin) in self.magnitudes.iter_mut().zip(self.buffer.iter()) {
            let now = bin.norm() * gain;
            growth += (now - *last).max(0.0).powi(2);
            *last = now;
        }
        growth.sqrt()
    }

    /// Energy explained by the first five partials. The local maximum is
    /// robust to pitch drift within one frequency bin.
    #[expect(
        clippy::cast_sign_loss,
        reason = "frequency bins derive from positive vocal frequencies and harmonic indices"
    )]
    pub fn support(&self, hz: f32) -> f32 {
        let mut power = 0.0;
        for n in 1..=5 {
            let idx = (hz * n as f32 * SIZE as f32 / FS as f32).round() as usize;
            if idx + 1 >= BINS {
                break;
            }
            let peak = self.magnitudes[idx.saturating_sub(1)..=idx + 1]
                .iter()
                .copied()
                .fold(0.0, f32::max);
            power += peak.powi(2) / (n as f32).sqrt();
        }
        power.sqrt()
    }
}
