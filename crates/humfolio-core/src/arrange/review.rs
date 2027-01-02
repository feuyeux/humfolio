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

// Choose octave placements that keep each voice in an idiomatic register while
// preserving chord voicing shapes and pitch classes. Whole-voicing octave shifts
// are preferred over scattered per-note jumps; semitone clusters and melody
// semitone rubs are avoided without pushing chord tones out of unison.
fn pitch_center(pitches: &[u8]) -> u8 {
    if pitches.is_empty() {
        return 60;
    }
    let sum: u32 = pitches.iter().map(|&p| u32::from(p)).sum();
    ((sum + pitches.len() as u32 / 2) / pitches.len() as u32) as u8
}

fn octave_fold(mut pitch: i32, range: &std::ops::RangeInclusive<u8>) -> u8 {
    let lo = i32::from(*range.start());
    let hi = i32::from(*range.end());
    while pitch < lo {
        pitch += 12;
    }
    while pitch > hi {
        pitch -= 12;
    }
    pitch.clamp(lo, hi) as u8
}

pub(super) fn voice(
    melody: &Melody,
    role: TrackRole,
    previous: &[TrackEvent],
    events: &mut [TrackEvent],
) {
    events.sort_by_key(|e| (e.onset_tick, e.pitch));
    let last = previous.last().map(|n| n.onset_tick);
    let mut prev_voices: Vec<u8> = previous
        .iter()
        .rev()
        .take_while(|e| Some(e.onset_tick) == last)
        .map(|n| n.pitch)
        .collect();
    prev_voices.sort_unstable();

    let lead_max = melody.notes().iter().map(|n| n.pitch).max().unwrap_or(67);
    let (range, target_center, spread_limit) = match role {
        TrackRole::Bass => (28..=55, 40u8, 24u8),
        TrackRole::Piano => (33..=lead_max.saturating_add(18).clamp(76, 88), 62, 24),
        TrackRole::Keyboard => (48..=lead_max.saturating_add(14).clamp(72, 80), 62, 19),
        TrackRole::Guitar => (40..=lead_max.saturating_add(14).clamp(70, 76), 58, 18),
        TrackRole::Pad => (44..=lead_max.saturating_add(16).clamp(74, 82), 60, 24),
        TrackRole::Strings => (36..=lead_max.saturating_add(20).clamp(78, 86), 62, 24),
        TrackRole::Pluck => (52..=lead_max.saturating_add(20).clamp(78, 86), 68, 19),
        TrackRole::Drums | TrackRole::MelodyGuide => return,
    };
    let lead = melody.notes();

    // (unison penalty, semitone rub penalty, max overlapping lead pitch)
    let lead_relation = |pitch: u8, onset: u64, end: u64| -> (u32, u32, Option<u8>) {
        let first = lead.partition_point(|n| n.onset_tick + n.duration_tick <= onset);
        let last_idx = lead.partition_point(|n| n.onset_tick < end);
        let mut unison = 0u32;
        let mut rub = 0u32;
        let mut max_lead = None;
        for n in &lead[first..last_idx] {
            let d = pitch.abs_diff(n.pitch);
            if d == 0 {
                unison += 14;
            } else if d == 1 {
                rub += 26;
            }
            max_lead = Some(max_lead.map_or(n.pitch, |m: u8| m.max(n.pitch)));
        }
        (unison, rub, max_lead)
    };

    let score_voicing =
        |cand: &[u8], originals: &[u8], spans: &[(u64, u64)], prior: &[u8]| -> u32 {
            let mut score = 0u32;
            let mut lo = u8::MAX;
            let mut hi = 0u8;
            for (k, &p) in cand.iter().enumerate() {
                let (onset, end) = spans[k];
                let (unison, rub, max_lead) = lead_relation(p, onset, end);
                score += unison + rub;
                if let Some(ml) = max_lead {
                    if p > ml + 7 {
                        score += u32::from(p - ml - 7) * 8;
                    }
                }
                score += u32::from(p.abs_diff(originals[k]) / 12) * 36;
                if !prior.is_empty() {
                    let motion = prior
                        .iter()
                        .map(|&q| u32::from(p.abs_diff(q)))
                        .min()
                        .unwrap_or(0);
                    score += motion * 2;
                }
                for &q in &cand[..k] {
                    let d = p.abs_diff(q);
                    if d == 0 {
                        score += 180;
                    } else if d == 1 {
                        score += 150;
                    }
                }
                lo = lo.min(p);
                hi = hi.max(p);
            }
            score += u32::from(hi.saturating_sub(lo).saturating_sub(spread_limit)) * 20;
            score += u32::from(pitch_center(cand).abs_diff(target_center)) * 3;
            score
        };

    for attack in events.chunk_by_mut(|a, b| a.onset_tick == b.onset_tick) {
        let originals: Vec<u8> = attack.iter().map(|e| e.pitch).collect();
        let spans: Vec<(u64, u64)> = attack
            .iter()
            .map(|e| (e.onset_tick, e.onset_tick + e.duration_tick))
            .collect();

        let mut candidates: Vec<Vec<u8>> = Vec::new();
        for shift in [0i32, -12, 12, -24, 24] {
            let mut cand: Vec<u8> = originals
                .iter()
                .map(|&o| octave_fold(i32::from(o) + shift, &range))
                .collect();
            // Local octave-only refinement: fix clusters/dups without breaking the shape.
            for _ in 0..2 {
                for k in 0..cand.len() {
                    let mut best_p = cand[k];
                    let mut best_local = u32::MAX;
                    for delta in [-12i32, 0, 12] {
                        let p = octave_fold(i32::from(originals[k]) + delta, &range);
                        let (onset, end) = spans[k];
                        let (unison, rub, _ml) = lead_relation(p, onset, end);
                        let mut local =
                            unison + rub + u32::from(p.abs_diff(originals[k]) / 12) * 36;

                        for (j, &q) in cand.iter().enumerate() {
                            if j == k {
                                continue;
                            }
                            let d = p.abs_diff(q);
                            if d == 0 {
                                local += 180;
                            } else if d == 1 {
                                local += 150;
                            }
                        }
                        if local < best_local {
                            best_local = local;
                            best_p = p;
                        }
                    }
                    cand[k] = best_p;
                }
            }
            candidates.push(cand);
        }
        candidates.push(originals.clone());

        let best = {
            candidates
                .into_iter()
                .min_by_key(|c| score_voicing(c, &originals, &spans, &prev_voices))
                .unwrap_or_else(|| originals.clone())
        };

        for ((event, &pitch), &(onset, end)) in attack.iter_mut().zip(&best).zip(&spans) {
            event.pitch = pitch;
            let (_, _, max_lead) = lead_relation(pitch, onset, end);
            if role != TrackRole::Bass && max_lead.is_some_and(|ml| pitch > ml + 28) {
                event.velocity = (u16::from(event.velocity) * 74 / 100).max(32) as u8;
            }
        }
        prev_voices = best;
        prev_voices.sort_unstable();
    }
}
