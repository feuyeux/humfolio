//! Re-grid only the tapped region. A preview and the final commit both run
//! this same projection, inside DraftEditor's copy-on-write transaction.

use super::{ConflictChoice, OverlapResolution};
use crate::{
    BeatAnchor, BeatMap, Draft, ErrorCode, HumfolioError, Result, ScoreNote, MAX_BPM,
    MAX_CLIP_FRAMES, MIN_BPM, SAMPLE_RATE, TICKS_PER_QUARTER,
};

const GRID: u64 = TICKS_PER_QUARTER / 4;

pub(super) fn project(
    draft: &mut Draft,
    anchors: Vec<BeatAnchor>,
    resolution: &OverlapResolution,
) -> Result<()> {
    // Bound the time and score axes before interpolating or rounding.
    if anchors.last().is_some_and(|p| {
        p.frame > MAX_CLIP_FRAMES
            || p.tick
                > MAX_CLIP_FRAMES / SAMPLE_RATE * u64::from(MAX_BPM) * TICKS_PER_QUARTER / 60
                    + 4 * TICKS_PER_QUARTER
    }) {
        return Err(HumfolioError::new(
            ErrorCode::InvalidBeatMap,
            "rebeat anchor exceeds score bounds",
        ));
    }
    let map = BeatMap::new(
        String::new(),
        String::new(),
        String::new(),
        anchors,
        None,
        0,
    )?;
    let original: Vec<_> = draft.notes.iter().map(timing).collect();
    let fixed: std::collections::BTreeSet<_> = draft.manual_edit_ids.iter().collect();
    let mut editable = Vec::with_capacity(draft.notes.len());
    for note in &mut draft.notes {
        let range = note
            .source_frame_range
            .filter(|_| !fixed.contains(&note.event_id));
        let projected = range.and_then(|(start, end)| {
            let a = snapped(&map, start)?;
            let b = snapped(&map, end)?;
            if b > a {
                return Some((a, b - a));
            }
            // A short ornament can fall entirely inside a single grid cell.
            // Keep both raw endpoints instead of crossing a fixed anchor.
            let start = map.tick_at_frame(start)?;
            let end = map.tick_at_frame(end)?;
            (end > start).then(|| (start, end - start))
        });
        editable.push(projected.is_some());
        if let Some(pos) = projected {
            restore(note, pos);
        }
    }
    let mut i = 1;
    while i < draft.notes.len() {
        let prev = &draft.notes[i - 1];
        let current = &draft.notes[i];
        let next_start = current.onset_tick;
        if prev.end_tick().is_some_and(|end| end <= next_start) {
            i += 1;
            continue;
        }
        let choice = match resolution {
            OverlapResolution::PauseOnConflict => None,
            OverlapResolution::ShortenPrevious => Some(ConflictChoice::Shorten),
            OverlapResolution::SkipConflicting => Some(ConflictChoice::Skip),
            OverlapResolution::PerConflict(choices) => choices.get(&prev.event_id).copied(),
        };
        match choice {
            Some(ConflictChoice::Shorten) if editable[i - 1] && prev.onset_tick < next_start => {
                draft.notes[i - 1].duration_tick = next_start - prev.onset_tick;
                i += 1;
            }
            Some(ConflictChoice::Skip) if editable[i - 1] || editable[i] => {
                // Roll back just this pair. Re-test the left neighbor in case
                // its new offset now crosses the restored onset.
                for j in [i - 1, i] {
                    restore(&mut draft.notes[j], original[j]);
                    editable[j] = false;
                }
                i = i.saturating_sub(1).max(1);
            }
            _ => {
                return Err(HumfolioError::new(
                    ErrorCode::NoteOverlap,
                    format!(
                        "rebeat conflict between '{}' and '{}'",
                        prev.event_id, current.event_id
                    ),
                )
                .with_events(vec![prev.event_id.clone(), current.event_id.clone()]));
            }
        }
    }
    // A local patch must not change the tempo of untouched material.
    let first = map.anchors()[0];
    let last = map.anchors()[map.anchors().len() - 1];
    if first.tick == 0
        && draft.notes.iter().all(|n| {
            n.source_frame_range
                .is_some_and(|(start, end)| start >= first.frame && end <= last.frame)
        })
    {
        let den = (last.frame - first.frame) * TICKS_PER_QUARTER;
        let bpm = (SAMPLE_RATE * 60 * last.tick + den / 2) / den;
        draft.bpm = bpm.clamp(u64::from(MIN_BPM), u64::from(MAX_BPM)) as u16;
    }
    Ok(())
}

fn timing(note: &ScoreNote) -> (u64, u64) {
    (note.onset_tick, note.duration_tick)
}

fn restore(note: &mut ScoreNote, value: (u64, u64)) {
    (note.onset_tick, note.duration_tick) = value;
}

fn snapped(map: &BeatMap, frame: u64) -> Option<u64> {
    let tick = map.tick_at_frame(frame)?;
    let idx = map.anchors().partition_point(|p| p.frame < frame);
    let upper = map.anchors().get(idx)?;
    if upper.frame == frame {
        return Some(upper.tick);
    }
    let lower = map.anchors().get(idx.checked_sub(1)?)?;
    Some(((tick + GRID / 2) / GRID * GRID).clamp(lower.tick, upper.tick))
}
