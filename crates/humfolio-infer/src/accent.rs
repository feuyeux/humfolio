//! A separate acoustic check of the symbolic meter guess. The source clip
//! never needs to cross the process boundary again after transcription.
use humfolio_core::{
    quantize::{fit_vocal_anchors, quantize_raw_notes, QuantizeOptions, QuantizeOutput},
    Meter, RawNote, Result, ScoreNote,
};
use humfolio_media::PreparedClip;

pub fn quantize_clip(
    project_id: &str,
    draft_id: &str,
    clip_id: &str,
    raw_notes_in: &[RawNote],
    opts: &QuantizeOptions,
    clip: &PreparedClip,
) -> Result<QuantizeOutput> {
    let mut q = quantize_raw_notes(project_id, draft_id, clip_id, raw_notes_in, opts)?;
    if opts.first_downbeat_frame.is_some() || q.draft.notes.len() < 7 {
        return Ok(q);
    }
    let levels: Vec<_> = q.draft.notes.iter().map(|n| level(clip, n)).collect();
    let mut best = 0.20;
    for meter in [Meter::FourFour, Meter::ThreeFour] {
        if opts.override_meter.is_some_and(|m| m != meter) {
            continue;
        }
        let bar = meter.bar_ticks();
        for phase in (0..bar).step_by(240) {
            let mut strong = Vec::new();
            let mut weak = Vec::new();
            for (n, &rms) in q.draft.notes.iter().zip(&levels) {
                if n.onset_tick % bar == phase {
                    strong.push(rms);
                } else {
                    weak.push(rms);
                }
            }
            if strong.len() < 3 || weak.len() < 3 {
                continue;
            }
            // Require recurring accents to survive the removal of the
            // loudest downbeat and a single weak outlier.
            strong.sort_by(f64::total_cmp);
            weak.sort_by(f64::total_cmp);
            let floor = strong[..strong.len() - 1].iter().sum::<f64>() / (strong.len() - 1) as f64;
            let ceiling = weak[1..].iter().sum::<f64>() / (weak.len() - 1) as f64;
            let contrast = 1.0 - ceiling / floor.max(1e-6);
            if contrast > best {
                best = contrast;
                q.estimated_meter = meter;
                q.draft.meter = meter;
                q.draft.pickup_ticks = phase;
            }
        }
    }
    if best > 0.20 {
        (q.beat_anchors, q.residual_p95_ms) = fit_vocal_anchors(
            &q.draft.notes,
            q.draft.meter,
            q.draft.pickup_ticks,
            q.draft.bpm,
        );
    }
    Ok(q)
}

fn level(clip: &PreparedClip, note: &ScoreNote) -> f64 {
    let Some((a, b)) = note.source_frame_range else {
        return 0.0;
    };
    let index =
        |frame: u64| (frame.saturating_sub(clip.trimmed_leading_silence_frames) / 3) as usize;
    let start = index(a);
    let end = index(b).min(clip.analysis_mono_16k.len());
    let margin = (end.saturating_sub(start) / 5).min(960);
    let Some(signal) = clip.analysis_mono_16k.get(start + margin..end - margin) else {
        return 0.0;
    };
    (signal.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / signal.len().max(1) as f64).sqrt()
}
