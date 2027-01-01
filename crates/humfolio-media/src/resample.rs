//! Zero-delay offline sample-rate conversion shared by capture and import.
//! Use integer source positions so a ten-minute take has no accumulating
//! phase drift. Each phase reuses the same centered Hann-windowed sinc.
use super::*;

pub fn resample_mono_linear_phase(input: &[f32], src_sr: u64, dst_sr: u64) -> Vec<f32> {
    resample_interleaved_linear_phase(input, 1, src_sr, dst_sr)
}

/// Returns no frames for malformed interleaving, invalid rates or output
/// beyond the workspace memory limit. Capture and decode validate these first.
pub fn resample_interleaved_linear_phase(
    input: &[f32],
    channels: usize,
    src_sr: u64,
    dst_sr: u64,
) -> Vec<f32> {
    resample_cancellable(input, channels, src_sr, dst_sr, &AtomicBool::new(false))
        .unwrap_or_default()
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

pub fn resample_cancellable(
    input: &[f32],
    channels: usize,
    src_sr: u64,
    dst_sr: u64,
    cancelled: &AtomicBool,
) -> Result<Vec<f32>> {
    check_cancelled(cancelled)?;
    if channels == 0
        || !input.len().is_multiple_of(channels)
        || !(1..=768_000).contains(&src_sr)
        || !(1..=768_000).contains(&dst_sr)
    {
        return Err(HumfolioError::new(
            ErrorCode::UnsupportedAudio,
            "invalid sample format",
        ));
    }
    let frames = input.len() / channels;
    let output_frames = ((frames as u128 * u128::from(dst_sr) + u128::from(src_sr / 2))
        / u128::from(src_sr)) as usize;
    if output_frames > 128 * 1024 * 1024 / channels {
        return Err(HumfolioError::new(
            ErrorCode::ClipRange,
            "normalized audio exceeds memory budget",
        ));
    }
    if frames == 0 || src_sr == dst_sr {
        return Ok(input.to_vec());
    }

    // Exact rational phases for 44.1/48/96/16 kHz. Unusual rates are
    // quantized to at most 1/2048 of an input sample either way.
    let phases = (dst_sr / gcd(src_sr, dst_sr)).min(1024);
    let ratio = (dst_sr as f64 / src_sr as f64).min(1.);
    let half = (16. / ratio).ceil().min(64.) as usize;
    let taps = 2 * half + 1;
    let cutoff = ratio * 0.92;
    let mut weights = Vec::with_capacity(taps * (phases as usize + 1));
    for phase in 0..=phases {
        let frac = phase as f64 / phases as f64;
        for i in 0..taps {
            let x = i as f64 - half as f64 - frac;
            let arg = std::f64::consts::PI * x;
            let sinc = if x == 0. {
                cutoff
            } else {
                (arg * cutoff).sin() / arg
            };
            weights.push(
                sinc * 0.5
                    * (1.
                        + (arg / half as f64)
                            .clamp(-std::f64::consts::PI, std::f64::consts::PI)
                            .cos()),
            );
        }
    }

    let mut out = Vec::with_capacity(output_frames * channels);
    for frame in 0..output_frames {
        if frame.is_multiple_of(4096) {
            check_cancelled(cancelled)?;
        }
        let numerator = frame as u64 * src_sr;
        let center = (numerator / dst_sr) as usize;
        let phase = ((numerator % dst_sr) * phases + dst_sr / 2) / dst_sr;
        let begin = center.saturating_sub(half);
        let end = (center + half + 1).min(frames);
        let start = phase as usize * taps + half.saturating_sub(center);
        let coeff = &weights[start..start + end - begin];
        let norm: f64 = coeff.iter().sum();
        let window = &input[begin * channels..end * channels];
        for ch in 0..channels {
            let acc = window[ch..]
                .iter()
                .step_by(channels)
                .zip(coeff)
                .map(|(&s, w)| f64::from(s) * w)
                .sum::<f64>();
            out.push(if norm.abs() > 1e-12 {
                (acc / norm) as f32
            } else {
                0.
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polyphase_preserves_dc_edges_and_rejects_nyquist_aliases() {
        for (src, dst) in [
            (44_100, 48_000),
            (96_000, 48_000),
            (48_000, 16_000),
            (44_101, 48_000),
        ] {
            let dc = resample_mono_linear_phase(&vec![0.25; 4410], src, dst);
            assert!(!dc.is_empty() && dc.iter().all(|v| (*v - 0.25).abs() < 1e-6));
        }
        let nyquist = [1., -1.].repeat(2400);
        let out = resample_mono_linear_phase(&nyquist, 48_000, 16_000);
        assert!(out[20..1580].iter().all(|s| s.abs() < 0.0001));
    }
}
