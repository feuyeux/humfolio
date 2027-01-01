//! Second pass over the whole-bar path. Require actual half-bar evidence
//! before paying for another chord. Preserve pitch classes during voicing.
use super::chord_transition;
use crate::{ChordSlot, ChordSymbol, KeySignature, Melody, Style, TrackEvent, TrackRole, POLICY};

pub(super) struct Review<'a> {
    pub melody: &'a Melody,
    pub palette: &'a [ChordSymbol],
    pub key: KeySignature,
    pub style: Style,
    pub profile: u8,
}

impl Review<'_> {
    pub fn split(
        &self,
        slot: &ChordSlot,
        before: Option<ChordSymbol>,
        after: Option<ChordSymbol>,
    ) -> Option<[ChordSlot; 2]> {
        let half = slot.duration_tick / 2;
        let start = slot.onset_tick;
        let mid = start + half;
        let end = mid + half;
        let notes = self.melody.notes();
        let slice = &notes[notes.partition_point(|n| n.onset_tick < start)
            ..notes.partition_point(|n| n.onset_tick < end)];
        let (left, right) = slice.split_at(slice.partition_point(|n| n.onset_tick < mid));
        // Avoid harmonizing every melodic step, passing note or sustained tone.
        if [left, right]
            .iter()
            .any(|s| s.len() < 2 || s.iter().all(|n| n.pitch % 12 == s[0].pitch % 12))
            || right[0].onset_tick != mid
            || right[0].duration_tick < 240
        {
            return None;
        }
        let support = |chord: ChordSymbol| {
            let pcs = chord.pitch_classes();
            let mut score = [0.; 2];
            for n in slice {
                if pcs.contains(&(n.pitch % 12)) {
                    let i = usize::from(n.onset_tick >= mid);
                    let duration = n.duration_tick.min([mid, end][i] - n.onset_tick);
                    score[i] += duration as f64 / slot.duration_tick as f64;
                }
            }
            score
        };
        let votes: Vec<_> = self
            .palette
            .iter()
            .copied()
            .map(|c| (c, support(c)))
            .collect();
        let single = votes.iter().map(|(_, s)| s[0] + s[1]).fold(0., f64::max);
        let edge = |a, b| chord_transition(a, b, self.key, self.style, self.profile);
        let mut best = None;
        let mut high = f64::NEG_INFINITY;
        for &(a, x) in &votes {
            for &(b, y) in &votes {
                if a.root_pc == b.root_pc || x[0] + y[1] - single < POLICY.split_gain {
                    continue;
                }
                let context = before.map_or(0., |p| edge(p, a))
                    + edge(a, b)
                    + after.map_or(0., |n| edge(b, n));
                let rank = x[0] + y[1] + 0.04 * context;
                if rank > high {
                    high = rank;
                    let part = |chord, onset_tick| ChordSlot {
                        chord,
                        onset_tick,
                        duration_tick: half,
                        alternative: Some(slot.chord),
                        ..*slot
                    };
                    best = Some([part(a, start), part(b, mid)]);
                }
            }
        }
        best
    }
}

// Choose octave placements that keep each voice connected to the previous
// attack without splitting chords unnecessarily or masking the lead melody.
fn pitch_center(pitches: &[u8]) -> Option<u8> {
    if pitches.is_empty() {
        return None;
    }
    let sum: u32 = pitches.iter().map(|&p| u32::from(p)).sum();
    Some(((sum + pitches.len() as u32 / 2) / pitches.len() as u32) as u8)
}

fn nearest_prior_distance(pitch: u8, prior_voices: &[u8]) -> u32 {
    prior_voices
        .iter()
        .map(|&prev| u32::from(pitch.abs_diff(prev)))
        .min()
        .unwrap_or(0)
}

fn octave_variants(original: u8, range: &std::ops::RangeInclusive<u8>) -> Vec<u8> {
    [
        Some(original),
        original.checked_sub(12),
        original.checked_add(12),
    ]
    .into_iter()
    .flatten()
    .filter(|p| range.contains(p))
    .collect()
}

pub(super) fn voice(
    melody: &Melody,
    role: TrackRole,
    previous: &[TrackEvent],
    events: &mut [TrackEvent],
) {
    if role == TrackRole::Drums {
        return;
    }
    events.sort_by_key(|e| (e.onset_tick, e.pitch));
    let last = previous.last().map(|n| n.onset_tick);
    let mut prev_voices: Vec<_> = previous
        .iter()
        .rev()
        .take_while(|e| Some(e.onset_tick) == last)
        .map(|n| n.pitch)
        .collect();
    prev_voices.sort_unstable();
    let mut prev_center = pitch_center(&prev_voices);
    let range = if role == TrackRole::Bass {
        28..=53
    } else {
        36..=81
    };
    let spread_limit = match role {
        TrackRole::Piano | TrackRole::Strings | TrackRole::Pad => 18u8,
        TrackRole::Guitar | TrackRole::Pluck => 15u8,
        _ => 12u8,
    };
    let lead = melody.notes();
    let collides = |pitch: u8, onset: u64, end: u64| {
        let first = lead.partition_point(|n| n.onset_tick + n.duration_tick <= onset);
        let last_idx = lead.partition_point(|n| n.onset_tick < end);
        lead[first..last_idx]
            .iter()
            .any(|n| pitch.abs_diff(n.pitch) <= POLICY.masking_distance)
    };
    let above_lead = |pitch: u8, onset: u64, end: u64| {
        if role == TrackRole::Bass {
            return false;
        }
        let first = lead.partition_point(|n| n.onset_tick + n.duration_tick <= onset);
        let last_idx = lead.partition_point(|n| n.onset_tick < end);
        lead[first..last_idx].iter().any(|n| pitch > n.pitch)
    };

    for attack in events.chunk_by_mut(|a, b| a.onset_tick == b.onset_tick) {
        let originals: Vec<u8> = attack.iter().map(|e| e.pitch).collect();
        let spans: Vec<(u64, u64)> = attack
            .iter()
            .map(|e| (e.onset_tick, e.onset_tick + e.duration_tick))
            .collect();

        if attack.len() == 1 {
            let orig = originals[0];
            let (onset, end) = spans[0];
            let best = octave_variants(orig, &range)
                .into_iter()
                .min_by_key(|&p| {
                    let collision = u32::from(collides(p, onset, end)) * 200;
                    let motion = prev_center.map_or(0, |c| u32::from(p.abs_diff(c)) * 3);
                    let anchor = u32::from(p.abs_diff(orig));
                    let register_bias = u32::from(above_lead(p, onset, end)) * 4;
                    collision + motion + anchor + register_bias
                })
                .unwrap_or(orig);
            attack[0].pitch = best;
            prev_voices.clear();
            prev_voices.push(best);
            prev_center = Some(best);
            continue;
        }

        let score_voicing = |cand: &[u8]| -> u32 {
            let mut collisions = 0u32;
            let mut unisons = 0u32;
            let mut motion = 0u32;
            let mut anchor = 0u32;
            let mut register_bias = 0u32;
            let mut lo = u8::MAX;
            let mut hi = 0u8;
            for (k, &p) in cand.iter().enumerate() {
                let (onset, end) = spans[k];
                collisions += u32::from(collides(p, onset, end)) * 200;
                if cand[..k].contains(&p) {
                    unisons += 300;
                }
                if !prev_voices.is_empty() {
                    motion += nearest_prior_distance(p, &prev_voices) * 3;
                }
                anchor += u32::from(p.abs_diff(originals[k]));
                register_bias += u32::from(above_lead(p, onset, end)) * 4;
                lo = lo.min(p);
                hi = hi.max(p);
            }
            let spread = u32::from(hi.saturating_sub(lo).saturating_sub(spread_limit)) * 10;
            let center_motion = match (pitch_center(cand), prev_center) {
                (Some(cur), Some(prev)) => u32::from(cur.abs_diff(prev)) * 2,
                _ => 0,
            };
            collisions + unisons + spread + motion + center_motion + anchor + register_bias
        };

        let mut candidates: Vec<Vec<u8>> = Vec::with_capacity(7);
        for shift in [0i16, -12, 12] {
            let shifted: Vec<u8> = originals
                .iter()
                .map(|&orig| {
                    let target = i16::from(orig) + shift;
                    if let Ok(p) = u8::try_from(target) {
                        if range.contains(&p) {
                            return p;
                        }
                    }
                    // Bring out-of-range shifted notes back by octaves to preserve pitch class.
                    if target < i16::from(*range.start()) {
                        let mut p = orig;
                        while p < *range.start() && p + 12 <= *range.end() {
                            p += 12;
                        }
                        p
                    } else {
                        let mut p = orig;
                        while p > *range.end() && p >= *range.start() + 12 {
                            p -= 12;
                        }
                        p
                    }
                })
                .collect();

            // Produce a minimally adjusted variant for notes still masking the melody or clashing in unison.
            let mut refined = shifted.clone();
            let base_center = pitch_center(&shifted).unwrap_or(60);
            for k in 0..refined.len() {
                let (onset, end) = spans[k];
                let dup = refined[..k].contains(&refined[k]);
                if collides(refined[k], onset, end) || dup {
                    let current = refined[k];
                    let alt = octave_variants(originals[k], &range)
                        .into_iter()
                        .min_by_key(|&p| {
                            let c = u32::from(collides(p, onset, end)) * 200;
                            let d = u32::from(refined[..k].contains(&p)) * 300;
                            let dist = u32::from(p.abs_diff(base_center));
                            let stayed = u32::from(p.abs_diff(current)) / 6;
                            c + d + dist + stayed
                        })
                        .unwrap_or(current);
                    refined[k] = alt;
                }
            }
            candidates.push(shifted);
            candidates.push(refined);
        }

        // Greedy per-note fallback handles dense chromatic melody clusters.
        let mut greedy = Vec::with_capacity(attack.len());
        for (k, &orig) in originals.iter().enumerate() {
            let (onset, end) = spans[k];
            let prior = prev_voices.get(k).copied().or(prev_center).unwrap_or(orig);
            let picked = octave_variants(orig, &range)
                .into_iter()
                .min_by_key(|&p| {
                    u32::from(collides(p, onset, end)) * 200
                        + u32::from(greedy.contains(&p)) * 300
                        + u32::from(p.abs_diff(prior)) * 2
                        + u32::from(p.abs_diff(orig))
                })
                .unwrap_or(orig);
            greedy.push(picked);
        }
        candidates.push(greedy);

        if let Some(best) = candidates.into_iter().min_by_key(|c| score_voicing(c)) {
            for (event, &pitch) in attack.iter_mut().zip(&best) {
                event.pitch = pitch;
            }
            prev_voices = best;
            prev_voices.sort_unstable();
            prev_center = pitch_center(&prev_voices);
        }
    }
}
