//! Immutable stereo stems and a feeder-only mixer. The device callback never
//! owns an Arc to any stem, so reclaiming a large mix cannot stall the DAC.
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct PlaybackMix {
    stems: Vec<(Arc<Vec<f32>>, f32)>,
    frames: usize,
    limit: bool,
}

impl PlaybackMix {
    pub fn stereo(samples: Arc<Vec<f32>>) -> Self {
        Self {
            frames: samples.len() / 2,
            stems: vec![(samples, 1.)],
            limit: false,
        }
    }

    /// Gains are linear, not dB. Shorter stems end in silence.
    pub fn from_stems(stems: Vec<(Arc<Vec<f32>>, f32)>) -> Self {
        let frames = stems
            .iter()
            .map(|(pcm, _)| pcm.len() / 2)
            .max()
            .unwrap_or(0);
        Self {
            frames,
            stems,
            limit: true,
        }
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    pub fn render_interleaved(&self) -> Vec<f32> {
        let mut out = vec![0.; self.frames * 2];
        for (pcm, gain) in &self.stems {
            for (dst, src) in out.iter_mut().zip(pcm.iter()) {
                *dst += *src * gain;
            }
        }
        if self.limit {
            for sample in &mut out {
                *sample = soft_limit(*sample);
            }
        }
        out
    }

    fn frame(&self, index: usize) -> [f32; 2] {
        if index >= self.frames {
            return [0.; 2];
        }
        let mut pair = [0.; 2];
        for (pcm, gain) in &self.stems {
            let i = index * 2;
            if let Some([left, right]) = pcm.get(i..i + 2) {
                pair[0] += left * gain;
                pair[1] += right * gain;
            }
        }
        if self.limit {
            pair.map(soft_limit)
        } else {
            pair
        }
    }

    /// Catmull-Rom interpolation on device clocks other than 48 kHz.
    fn at(&self, cursor: f64) -> [f32; 2] {
        let i = cursor as usize;
        let x = (cursor - i as f64) as f32;
        let b = self.frame(i);
        if x == 0. || i >= self.frames {
            return b;
        }
        let a = self.frame(i.saturating_sub(1));
        let c = self.frame((i + 1).min(self.frames - 1));
        let d = self.frame((i + 2).min(self.frames - 1));
        std::array::from_fn(|j| {
            let m = 0.5 * (c[j] - a[j]);
            let n = 0.5 * (d[j] - b[j]);
            let diff = c[j] - b[j];
            b[j] + x * (m + x * (3. * diff - 2. * m - n + x * (m + n - 2. * diff)))
        })
    }
}

fn soft_limit(s: f32) -> f32 {
    if s.is_finite() && s.abs() > 0.90 {
        s.signum() * (0.90 + 0.08 * (s.abs() - 0.90).tanh())
    } else {
        s
    }
}

pub(crate) struct FeederMix {
    current: PlaybackMix,
    previous: Option<PlaybackMix>,
    fade_len: usize,
    remaining: usize,
}

impl FeederMix {
    pub(crate) fn new(current: PlaybackMix, device_rate: u64) -> Self {
        Self {
            current,
            previous: None,
            fade_len: (device_rate as usize / 100).max(1),
            remaining: 0,
        }
    }

    pub(crate) fn ready(&self) -> bool {
        self.remaining == 0
    }

    pub(crate) fn switch(&mut self, next: PlaybackMix) {
        self.previous = Some(std::mem::replace(&mut self.current, next));
        self.remaining = self.fade_len;
    }

    pub(crate) fn sample(&mut self, cursor: f64) -> [f32; 2] {
        let mut pair = self.current.at(cursor);
        if let Some(old) = &self.previous {
            let t = self.remaining as f32 / self.fade_len as f32;
            let before = old.at(cursor);
            for ch in 0..2 {
                pair[ch] += t * (before[ch] - pair[ch]);
            }
            self.remaining -= 1;
            if self.ready() {
                self.previous = None;
            }
        }
        pair.map(|s| if s.is_finite() { s.clamp(-1., 1.) } else { 0. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_is_clock_aligned_and_fades_without_silence() {
        let ramp: Vec<_> = (0..1024).flat_map(|i| [i as f32 / 2048.; 2]).collect();
        let mut mix = FeederMix::new(PlaybackMix::stereo(Arc::new(ramp)), 48_000);
        mix.switch(PlaybackMix::stereo(Arc::new(vec![0.75; 2048])));
        for i in 0..=480 {
            let cursor = f64::from(i) + 100.25;
            let t = i as f32 / 480.;
            let expected = cursor as f32 / 2048. * (1. - t) + 0.75 * t;
            assert!((mix.sample(cursor)[0] - expected).abs() < 1e-6);
        }
        assert!(mix.ready());
    }

    #[test]
    fn mixed_and_offline_samples_share_gain_tail_and_limiter() {
        let mix = PlaybackMix::from_stems(vec![
            (Arc::new(vec![0.5; 8]), 0.5),
            (Arc::new(vec![-1., 1., 0., 0.]), 2.),
        ]);
        let offline = mix.render_interleaved();
        let mut live = FeederMix::new(mix, 48_000);
        for (i, pair) in offline.as_chunks::<2>().0.iter().enumerate() {
            assert_eq!(live.sample(i as f64), *pair);
        }
        assert_eq!(offline[7], 0.25);
        assert!(offline[1] > 0.9 && offline[1] <= 0.98);
    }
}
