#![forbid(unsafe_code)]

//! Normative `EditOp` execution, undo/redo stacks (>= 100 steps), and `ForkDraft` (`01 R05-R07 / 02 §8.4`).

use serde::{Deserialize, Serialize};

use crate::{
    model::validate_single_voice, BeatAnchor, Draft, ErrorCode, HumfolioError, KeySignature,
    Melody, Meter, Result, ScoreNote, MAX_MIDI_PITCH, MIN_UNDO_DEPTH,
};

/// Strategy for handling note overlaps during `RebeatCommit` (`01 R06`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlapResolution {
    /// Pause and report `NOTE_OVERLAP` with conflicting event IDs so user chooses.
    PauseOnConflict,
    /// Shorten previous note to abut next onset (without shifting subsequent phrase).
    ShortenPrevious,
    /// Skip re-gridding the conflicting note while preserving its original position.
    SkipConflicting,
}

/// Normative `EditOp` enum (`02 §8.4`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum EditOp {
    ShiftPitch {
        event_id: String,
        semitones: i8,
    },
    ResizeDuration {
        event_id: String,
        delta_ticks: i64,
    },
    SplitNote {
        event_id: String,
        split_tick: u64,
        new_event_id: String,
    },
    BatchMergeNotes {
        event_ids: Vec<String>,
    },
    InsertNote {
        event_id: String,
        onset_tick: u64,
        duration_tick: u64,
        pitch: u8,
    },
    DeleteNote {
        event_id: String,
    },
    ConfirmDoubt {
        event_id: String,
    },
    RebeatCommit {
        meter: Option<Meter>,
        key_sig: Option<KeySignature>,
        downbeat_offset: Option<u64>,
        #[serde(default)]
        anchors: Vec<BeatAnchor>,
        overlap_resolution: OverlapResolution,
    },
    Undo,
    Redo,
}

/// Result of applying one `EditOp`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditResult {
    pub draft_rev: u64,
    pub affected_range: Option<(u64, u64)>,
}

/// Stateful editor over a `Draft` with monotonic `draft_rev` (incremented on Undo/Redo too)
/// and >= 100-step undo/redo history (`02 §7.5 / §8.2`).
#[derive(Clone, Debug)]
pub struct DraftEditor {
    draft: Draft,
    undo_stack: Vec<Draft>,
    redo_stack: Vec<Draft>,
    max_history: usize,
}

impl DraftEditor {
    pub fn new(draft: Draft) -> Self {
        Self {
            draft,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            max_history: MIN_UNDO_DEPTH.max(128),
        }
    }

    /// Fork a fresh editable `Draft` from an immutable `Melody` (`R07 / I-01`).
    pub fn fork_from_melody(melody: &Melody, new_draft_id: String, clip_id: String) -> Self {
        let draft = Draft {
            draft_id: new_draft_id,
            project_id: melody.project_id().to_string(),
            draft_rev: 1,
            base_melody_id: Some(melody.melody_id().to_string()),
            clip_id,
            meter: melody.meter(),
            bpm: melody.bpm(),
            key_sig: melody.key_sig(),
            pickup_ticks: melody.pickup_ticks(),
            has_beat_grid: true,
            notes: melody.notes().to_vec(),
            manual_edit_ids: Vec::new(),
        };
        Self::new(draft)
    }

    pub fn draft(&self) -> &Draft {
        &self.draft
    }

    pub fn into_draft(self) -> Draft {
        self.draft
    }

    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    /// Apply a normative `EditOp` atomically. On error, `self.draft` is unchanged.
    pub fn apply(&mut self, op: EditOp) -> Result<EditResult> {
        match op {
            EditOp::Undo => {
                let Some(mut prev) = self.undo_stack.pop() else {
                    return Err(HumfolioError::new(
                        ErrorCode::InvalidTransition,
                        "nothing to undo",
                    ));
                };
                let next_rev = self.draft.draft_rev + 1;
                let current_snapshot = self.draft.clone();
                self.redo_stack.push(current_snapshot);
                prev.draft_rev = next_rev;
                self.draft = prev;
                Ok(EditResult {
                    draft_rev: self.draft.draft_rev,
                    affected_range: self.full_span(),
                })
            }
            EditOp::Redo => {
                let Some(mut next) = self.redo_stack.pop() else {
                    return Err(HumfolioError::new(
                        ErrorCode::InvalidTransition,
                        "nothing to redo",
                    ));
                };
                let next_rev = self.draft.draft_rev + 1;
                let current_snapshot = self.draft.clone();
                self.undo_stack.push(current_snapshot);
                next.draft_rev = next_rev;
                self.draft = next;
                Ok(EditResult {
                    draft_rev: self.draft.draft_rev,
                    affected_range: self.full_span(),
                })
            }
            other => {
                let mut candidate = self.draft.clone();
                let affected = apply_mutating_op(&mut candidate, other)?;
                candidate.draft_rev = self.draft.draft_rev + 1;
                self.push_undo(self.draft.clone());
                self.redo_stack.clear();
                self.draft = candidate;
                Ok(EditResult {
                    draft_rev: self.draft.draft_rev,
                    affected_range: affected,
                })
            }
        }
    }

    fn push_undo(&mut self, snapshot: Draft) {
        if self.undo_stack.len() >= self.max_history {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(snapshot);
    }

    fn full_span(&self) -> Option<(u64, u64)> {
        let first = self.draft.notes.first()?;
        let last = self.draft.notes.last()?;
        Some((first.onset_tick, last.end_tick()?))
    }
}

fn apply_mutating_op(draft: &mut Draft, op: EditOp) -> Result<Option<(u64, u64)>> {
    match op {
        EditOp::ShiftPitch {
            event_id,
            semitones,
        } => {
            let note = draft
                .notes
                .iter_mut()
                .find(|n| n.event_id == event_id)
                .ok_or_else(|| {
                    HumfolioError::new(
                        ErrorCode::InvalidTransition,
                        format!("note '{event_id}' not found"),
                    )
                })?;
            let next_pitch = i16::from(note.pitch) + i16::from(semitones);
            if !(0..=i16::from(MAX_MIDI_PITCH)).contains(&next_pitch) {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!("shifted pitch {next_pitch} out of MIDI 0..=127"),
                ));
            }
            note.pitch = next_pitch as u8;
            note.doubt_reasons.clear();
            let range = Some((note.onset_tick, note.onset_tick + note.duration_tick));
            record_manual(draft, &event_id);
            Ok(range)
        }
        EditOp::ResizeDuration {
            event_id,
            delta_ticks,
        } => {
            let idx = draft
                .notes
                .iter()
                .position(|n| n.event_id == event_id)
                .ok_or_else(|| {
                    HumfolioError::new(
                        ErrorCode::InvalidTransition,
                        format!("note '{event_id}' not found"),
                    )
                })?;
            let cur = &draft.notes[idx];
            let new_dur_i = (cur.duration_tick as i128) + i128::from(delta_ticks);
            if new_dur_i <= 0 {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    "resized duration must be > 0",
                ));
            }
            let new_dur = new_dur_i as u64;
            let new_end = cur
                .onset_tick
                .checked_add(new_dur)
                .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "tick overflow"))?;
            // Check overlap against subsequent note WITHOUT shifting later phrases (`R05`).
            if let Some(next) = draft.notes.get(idx + 1) {
                if new_end > next.onset_tick {
                    return Err(HumfolioError::new(
                        ErrorCode::NoteOverlap,
                        format!(
                            "resizing '{}' to end {} overlaps next note '{}' at {}",
                            cur.event_id, new_end, next.event_id, next.onset_tick
                        ),
                    )
                    .with_events(vec![cur.event_id.clone(), next.event_id.clone()]));
                }
            }
            let onset = cur.onset_tick;
            draft.notes[idx].duration_tick = new_dur;
            record_manual(draft, &event_id);
            Ok(Some((onset, new_end)))
        }
        EditOp::SplitNote {
            event_id,
            split_tick,
            new_event_id,
        } => {
            if draft.notes.iter().any(|n| n.event_id == new_event_id) {
                return Err(HumfolioError::new(
                    ErrorCode::NoteOverlap,
                    format!("duplicate eventId '{new_event_id}'"),
                ));
            }
            let idx = draft
                .notes
                .iter()
                .position(|n| n.event_id == event_id)
                .ok_or_else(|| {
                    HumfolioError::new(
                        ErrorCode::InvalidTransition,
                        format!("note '{event_id}' not found"),
                    )
                })?;
            let orig = draft.notes[idx].clone();
            let orig_end = orig.onset_tick + orig.duration_tick;
            if split_tick <= orig.onset_tick || split_tick >= orig_end {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!(
                        "splitTick {split_tick} must lie strictly inside ({}, {orig_end})",
                        orig.onset_tick
                    ),
                ));
            }
            let left_dur = split_tick - orig.onset_tick;
            let right_dur = orig_end - split_tick;
            // Split source_frame_range proportionally if present.
            let (left_frames, right_frames) = match orig.source_frame_range {
                Some((f0, f1)) if f1 > f0 => {
                    let frac = (left_dur as f64) / (orig.duration_tick as f64);
                    let mid = f0 + ((f1 - f0) as f64 * frac).round() as u64;
                    (Some((f0, mid.max(f0 + 1).min(f1))), Some((mid.min(f1), f1)))
                }
                other => (other, other),
            };
            draft.notes[idx].duration_tick = left_dur;
            draft.notes[idx].source_frame_range = left_frames;
            let right = ScoreNote {
                event_id: new_event_id.clone(),
                pitch: orig.pitch,
                onset_tick: split_tick,
                duration_tick: right_dur,
                source_event_ids: orig.source_event_ids,
                source_frame_range: right_frames,
                spelling_override: orig.spelling_override,
                confirmed_doubt: false,
                doubt_reasons: Vec::new(),
            };
            draft.notes.insert(idx + 1, right);
            record_manual(draft, &event_id);
            record_manual(draft, &new_event_id);
            Ok(Some((orig.onset_tick, orig_end)))
        }
        EditOp::BatchMergeNotes { event_ids } => {
            if event_ids.len() < 2 {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    "BatchMergeNotes requires >= 2 eventIds",
                ));
            }
            let mut indices = Vec::with_capacity(event_ids.len());
            for id in &event_ids {
                let pos = draft
                    .notes
                    .iter()
                    .position(|n| &n.event_id == id)
                    .ok_or_else(|| {
                        HumfolioError::new(
                            ErrorCode::InvalidTransition,
                            format!("note '{id}' not found"),
                        )
                    })?;
                indices.push(pos);
            }
            indices.sort_unstable();
            indices.dedup();
            if indices.len() < 2 {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    "BatchMergeNotes requires >= 2 distinct notes",
                ));
            }
            // Must be contiguous in sequence so later notes/phrases are never shifted or swallowed.
            if indices.windows(2).any(|w| w[1] != w[0] + 1) {
                return Err(HumfolioError::new(
                    ErrorCode::NoteOverlap,
                    "BatchMergeNotes target notes must be contiguous without intervening notes",
                )
                .with_events(event_ids));
            }
            let first_idx = indices[0];
            let Some(&last_idx) = indices.last() else {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    "BatchMergeNotes requires at least two note indices",
                ));
            };
            let first = draft.notes[first_idx].clone();
            let last_end = draft.notes[last_idx].onset_tick + draft.notes[last_idx].duration_tick;
            let mut merged_sources = Vec::new();
            let mut min_frame: Option<u64> = None;
            let mut max_frame: Option<u64> = None;
            for n in &draft.notes[first_idx..=last_idx] {
                for sid in &n.source_event_ids {
                    if !merged_sources.contains(sid) {
                        merged_sources.push(sid.clone());
                    }
                }
                if let Some((f0, f1)) = n.source_frame_range {
                    min_frame = Some(min_frame.map_or(f0, |m| m.min(f0)));
                    max_frame = Some(max_frame.map_or(f1, |m| m.max(f1)));
                }
            }
            let merged = ScoreNote {
                event_id: first.event_id.clone(),
                pitch: first.pitch,
                onset_tick: first.onset_tick,
                duration_tick: last_end - first.onset_tick,
                source_event_ids: merged_sources,
                source_frame_range: min_frame.zip(max_frame),
                spelling_override: first.spelling_override,
                confirmed_doubt: false,
                doubt_reasons: Vec::new(),
            };
            draft.notes.splice(first_idx..=last_idx, [merged]);
            record_manual(draft, &first.event_id);
            Ok(Some((first.onset_tick, last_end)))
        }
        EditOp::InsertNote {
            event_id,
            onset_tick,
            duration_tick,
            pitch,
        } => {
            if pitch > MAX_MIDI_PITCH || duration_tick == 0 {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    "invalid pitch or duration for InsertNote",
                ));
            }
            let note = ScoreNote {
                event_id: event_id.clone(),
                pitch,
                onset_tick,
                duration_tick,
                source_event_ids: Vec::new(),
                source_frame_range: None,
                spelling_override: None,
                confirmed_doubt: false,
                doubt_reasons: Vec::new(),
            };
            let mut next_notes = draft.notes.clone();
            next_notes.push(note);
            next_notes.sort_by(|a, b| {
                a.onset_tick
                    .cmp(&b.onset_tick)
                    .then_with(|| a.event_id.cmp(&b.event_id))
            });
            validate_single_voice(&next_notes)?;
            draft.notes = next_notes;
            record_manual(draft, &event_id);
            Ok(Some((onset_tick, onset_tick + duration_tick)))
        }
        EditOp::DeleteNote { event_id } => {
            let idx = draft
                .notes
                .iter()
                .position(|n| n.event_id == event_id)
                .ok_or_else(|| {
                    HumfolioError::new(
                        ErrorCode::InvalidTransition,
                        format!("note '{event_id}' not found"),
                    )
                })?;
            let removed = draft.notes.remove(idx);
            // Deleting leaves a rest slot; subsequent notes are never shifted (`03 §3.2`).
            Ok(Some((
                removed.onset_tick,
                removed.onset_tick + removed.duration_tick,
            )))
        }
        EditOp::ConfirmDoubt { event_id } => {
            let note = draft
                .notes
                .iter_mut()
                .find(|n| n.event_id == event_id)
                .ok_or_else(|| {
                    HumfolioError::new(
                        ErrorCode::InvalidTransition,
                        format!("note '{event_id}' not found"),
                    )
                })?;
            note.confirmed_doubt = true;
            note.doubt_reasons.clear();
            Ok(Some((
                note.onset_tick,
                note.onset_tick + note.duration_tick,
            )))
        }
        EditOp::RebeatCommit {
            meter,
            key_sig,
            downbeat_offset,
            anchors,
            overlap_resolution,
        } => {
            // Changing key_sig changes pitch spelling ONLY — never alters MIDI pitch (`01 R06`).
            if let Some(ks) = key_sig {
                draft.key_sig = ks;
            }
            if let Some(m) = meter {
                draft.meter = m;
                // Preserve the downbeat grid, counting only a partial bar as pickup.
                draft.pickup_ticks %= m.bar_ticks();
            }
            if !anchors.is_empty() {
                if anchors.len() < 2
                    || anchors
                        .windows(2)
                        .any(|w| w[1].tick <= w[0].tick || w[1].frame <= w[0].frame)
                {
                    return Err(HumfolioError::new(
                        ErrorCode::InvalidBeatMap,
                        "rebeat anchors must strictly increase on tick and frame",
                    ));
                }
                draft.has_beat_grid = true;
            }
            if let Some(offset) = downbeat_offset {
                let bar = draft.meter.bar_ticks();
                draft.pickup_ticks = offset % bar;
                draft.has_beat_grid = true;
            }
            // Re-validate notes and resolve overlaps if requested (`R06`).
            draft.notes.sort_by(|a, b| {
                a.onset_tick
                    .cmp(&b.onset_tick)
                    .then_with(|| a.event_id.cmp(&b.event_id))
            });
            for i in 0..draft.notes.len().saturating_sub(1) {
                let cur_end = draft.notes[i].onset_tick + draft.notes[i].duration_tick;
                let next_onset = draft.notes[i + 1].onset_tick;
                if cur_end > next_onset {
                    match overlap_resolution {
                        OverlapResolution::PauseOnConflict => {
                            return Err(HumfolioError::new(
                                ErrorCode::NoteOverlap,
                                format!(
                                    "rebeat overlap between '{}' and '{}'",
                                    draft.notes[i].event_id,
                                    draft.notes[i + 1].event_id
                                ),
                            )
                            .with_events(vec![
                                draft.notes[i].event_id.clone(),
                                draft.notes[i + 1].event_id.clone(),
                            ]));
                        }
                        OverlapResolution::ShortenPrevious => {
                            if next_onset <= draft.notes[i].onset_tick {
                                return Err(HumfolioError::new(
                                    ErrorCode::NoteOverlap,
                                    "cannot shorten previous note to zero duration",
                                )
                                .with_events(vec![
                                    draft.notes[i].event_id.clone(),
                                    draft.notes[i + 1].event_id.clone(),
                                ]));
                            }
                            draft.notes[i].duration_tick = next_onset - draft.notes[i].onset_tick;
                        }
                        OverlapResolution::SkipConflicting => {
                            // Leave unchanged only if caller aborts this note; still enforce no overlap.
                            return Err(HumfolioError::new(
                                ErrorCode::NoteOverlap,
                                format!(
                                    "conflicting note '{}' skipped; resolve overlap before committing",
                                    draft.notes[i + 1].event_id
                                ),
                            )
                            .with_events(vec![
                                draft.notes[i].event_id.clone(),
                                draft.notes[i + 1].event_id.clone(),
                            ]));
                        }
                    }
                }
            }
            let span = draft
                .notes
                .first()
                .zip(draft.notes.last())
                .map(|(a, b)| (a.onset_tick, b.onset_tick + b.duration_tick));
            Ok(span)
        }
        EditOp::Undo | EditOp::Redo => Err(HumfolioError::new(
            ErrorCode::InvalidTransition,
            "undo/redo must be routed through DraftEditor::apply",
        )),
    }
}

fn record_manual(draft: &mut Draft, event_id: &str) {
    if !draft.manual_edit_ids.iter().any(|id| id == event_id) {
        draft.manual_edit_ids.push(event_id.to_string());
    }
}
