//! Review timing against the unsmoothed vocal envelope. Windowed pitch
//! analysis blurs boundaries, especially for low fundamentals.
use humfolio_core::RawNote;
use humfolio_media::PreparedClip;

const BLOCK: usize = 80; // 5 ms
const FRAMES: u64 = (BLOCK * 3) as u64;

pub(super) fn refine_edges(notes: &mut [RawNote], clip: &PreparedClip) {
    let envelope: Vec<f32> = clip
        .analysis_mono_16k
        .chunks(BLOCK)
        .map(|s| s.iter().map(|&x| x * x).sum::<f32>() / s.len() as f32)
        .collect();
    let origin = clip.trimmed_leading_silence_frames;
    let bin = |frame: u64| (frame.saturating_sub(origin) / FRAMES) as usize;
    let at = |i: usize| (origin + i as u64 * FRAMES).min(clip.source_clip.frame_count);
    let old_starts: Vec<_> = notes.iter().map(|n| n.start_frame).collect();
    for (index, n) in notes.iter_mut().enumerate() {
        let a = bin(n.start_frame);
        let b = bin(n.end_frame).min(envelope.len());
        let earliest = index
            .checked_sub(1)
            .map_or(0, |prev| old_starts[prev].midpoint(n.start_frame) + 1);
        if b <= a + 8 {
            continue;
        }
        // Require a true quiet valley. Continuous legato and chromatic
        // changes have no such evidence and keep the pitch-based boundary.
        let max = envelope[a..b].iter().copied().fold(0.0, f32::max);
        let quiet = |idx: usize| envelope[idx] < max * 0.025;
        let nearest = |i: usize| {
            (i.saturating_sub(10)..(i + 11).min(envelope.len()))
                .filter(|&k| quiet(k))
                .min_by_key(|&k| k.abs_diff(i))
        };
        if let Some(mut start) = nearest(a) {
            while start < b && quiet(start) {
                start += 1;
            }
            if start.abs_diff(a) <= 12 && start + 4 < b {
                n.start_frame = at(start).max(earliest);
                if let Some(next) = old_starts.get(index + 1) {
                    n.start_frame = n.start_frame.min(old_starts[index].midpoint(*next));
                }
            }
        }
        if let Some(mut end) = nearest(b) {
            while end > 0 && quiet(end - 1) {
                end -= 1;
            }
            if end.abs_diff(b) <= 12 && at(end) > n.start_frame {
                n.end_frame = at(end);
            }
        }
    }
    // If only one edge was refined, keep the original event order and
    // preserve a positive duration on both sides of a breath.
    for i in 1..notes.len() {
        let start = notes[i].start_frame;
        if start > notes[i - 1].start_frame {
            notes[i - 1].end_frame = notes[i - 1].end_frame.min(start);
        }
    }
}
