#![forbid(unsafe_code)]

//! Measure bar-splitting, tie conservation, rest insertion, and round-trip merging (`T-C01`).

use serde::{Deserialize, Serialize};

use crate::{ErrorCode, HumfolioError, Meter, Result, ScoreNote};

/// A single notated fragment within one measure, linking back to its canonical `event_id`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoreFragment {
    pub event_id: String,
    /// `0` = pickup (anacrusis) bar; `1..` = ordinary measures (`02 §1.2 D4`).
    pub bar_index: u32,
    pub pitch: u8,
    /// Absolute tick position in the melody timeline.
    pub abs_onset_tick: u64,
    /// Offset from the start of `bar_index`.
    pub onset_in_bar: u64,
    pub duration_tick: u64,
    /// True if tied forward to the next fragment of the same note.
    pub tie_start: bool,
    /// True if tied from the previous fragment of the same note (does NOT re-trigger onset).
    pub tie_stop: bool,
}

/// Either a notated note fragment or a filler rest inside a measure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MeasureItem {
    Note(ScoreFragment),
    Rest {
        bar_index: u32,
        onset_in_bar: u64,
        duration_tick: u64,
    },
}

/// Split an arbitrary `(onset_tick, duration_tick)` across measure boundaries with pickup support.
///
/// Ordinary bars start at `bar_index = 1` (at `tick = pickup_ticks`); if `pickup_ticks > 0`,
/// ticks in `[0, pickup_ticks)` belong to `bar_index = 0`.
///
/// Regression baseline (`02 §8.2`): 4/4 (`bar = 1920`), `pickup = 0`, `onset = 1680`, `dur = 720`
/// splits into `(bar 1, onset_in_bar=1680, dur=240, tie_start=true)` and
/// `(bar 2, onset_in_bar=0, dur=480, tie_stop=true)`.
pub fn split_note_at_bars(
    note: &ScoreNote,
    meter: Meter,
    pickup_ticks: u64,
) -> Result<Vec<ScoreFragment>> {
    let bar_ticks = meter.bar_ticks();
    if note.duration_tick == 0 || bar_ticks == 0 {
        return Err(HumfolioError::new(
            ErrorCode::InvalidTransition,
            "note duration and bar length must be positive",
        ));
    }
    let end = note
        .onset_tick
        .checked_add(note.duration_tick)
        .ok_or_else(|| {
            HumfolioError::new(ErrorCode::InvalidTransition, "note duration overflow")
        })?;

    let mut out = Vec::new();
    let mut pos = note.onset_tick;
    while pos < end {
        if out.len() >= 4096 {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "note spans too many measures",
            ));
        }
        let (bar_index, bar_start, bar_end) = if pickup_ticks > 0 && pos < pickup_ticks {
            (0u32, 0u64, pickup_ticks)
        } else {
            let rel = pos - pickup_ticks;
            let idx0 = rel / bar_ticks;
            let b_start = pickup_ticks + idx0 * bar_ticks;
            (
                u32::try_from(idx0 + 1).map_err(|_| {
                    HumfolioError::new(ErrorCode::InvalidTransition, "bar index overflow")
                })?,
                b_start,
                b_start + bar_ticks,
            )
        };
        let seg_end = end.min(bar_end);
        let seg_dur = seg_end - pos;
        let is_first = pos == note.onset_tick;
        let is_last = seg_end == end;
        out.push(ScoreFragment {
            event_id: note.event_id.clone(),
            bar_index,
            pitch: note.pitch,
            abs_onset_tick: pos,
            onset_in_bar: pos - bar_start,
            duration_tick: seg_dur,
            tie_start: !is_last,
            tie_stop: !is_first,
        });
        pos = seg_end;
    }
    Ok(out)
}

/// Build complete per-measure layout (including rests, pickup bar 0, and incomplete final bar).
pub fn build_measure_layout(
    notes: &[ScoreNote],
    meter: Meter,
    pickup_ticks: u64,
) -> Result<Vec<(u32, Vec<MeasureItem>)>> {
    let mut all_frags = Vec::new();
    for n in notes {
        all_frags.extend(split_note_at_bars(n, meter, pickup_ticks)?);
    }
    if all_frags.is_empty() {
        return Ok(Vec::new());
    }
    let bar_ticks = meter.bar_ticks();
    let first_bar = if pickup_ticks > 0 { 0u32 } else { 1u32 };
    let last_bar = all_frags
        .iter()
        .map(|f| f.bar_index)
        .max()
        .unwrap_or(first_bar);

    let mut measures = Vec::new();
    for bar in first_bar..=last_bar {
        let bar_cap = if bar == 0 { pickup_ticks } else { bar_ticks };
        let mut items = Vec::new();
        let mut cursor = 0u64;
        for frag in all_frags.iter().filter(|f| f.bar_index == bar) {
            if frag.onset_in_bar > cursor {
                items.push(MeasureItem::Rest {
                    bar_index: bar,
                    onset_in_bar: cursor,
                    duration_tick: frag.onset_in_bar - cursor,
                });
            }
            items.push(MeasureItem::Note(frag.clone()));
            cursor = frag.onset_in_bar + frag.duration_tick;
        }
        if cursor < bar_cap {
            items.push(MeasureItem::Rest {
                bar_index: bar,
                onset_in_bar: cursor,
                duration_tick: bar_cap - cursor,
            });
        }
        measures.push((bar, items));
    }
    Ok(measures)
}

/// Merge tied fragments back into `(pitch, onset_tick, duration_tick)` sounding events (`T-C01`).
///
/// Adjacent identical pitches WITHOUT ties remain two distinct onsets.
pub fn merge_tied_fragments(fragments: &[ScoreFragment]) -> Vec<(u8, u64, u64)> {
    let mut merged: Vec<(u8, u64, u64, bool)> = Vec::new(); // (pitch, onset, dur, expecting_tie_stop)
    for f in fragments {
        if f.tie_stop {
            if let Some(last) = merged.last_mut() {
                if last.3 && last.0 == f.pitch && last.1 + last.2 == f.abs_onset_tick {
                    last.2 += f.duration_tick;
                    last.3 = f.tie_start;
                    continue;
                }
            }
        }
        merged.push((f.pitch, f.abs_onset_tick, f.duration_tick, f.tie_start));
    }
    merged
        .into_iter()
        .map(|(p, onset, dur, _)| (p, onset, dur))
        .collect()
}
