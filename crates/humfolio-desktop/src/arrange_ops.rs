#![forbid(unsafe_code)]

//! Free orchestration controls on `AppController`: custom backing track selection,
//! per-track timbre switching, soloing, harmony flavor, direct chord picking,
//! and distinct-variation checks.

use humfolio_core::arrange::{diatonic_chord_palette, rebuild_arrangement_tracks, set_bar_chord};
use humfolio_core::{
    default_instrumentation_for_style, Arrangement, BackingTrackSpec, ChordSymbol, ErrorCode,
    HarmonyFlavor, HumfolioError, Result, Style, TrackRole, TrackTimbre,
};
use uuid::Uuid;

use crate::state::AppController;

impl AppController {
    /// Active backing instrumentation (custom user selection, or curated default for `active_style`).
    pub fn effective_instrumentation(&self) -> Vec<BackingTrackSpec> {
        match self.custom_instrumentation.as_deref() {
            Some(specs) => specs.to_vec(),
            None => default_instrumentation_for_style(self.active_style),
        }
    }

    /// Select a style preset (updates groove flavor & resets instrumentation to that style's band).
    pub fn select_style_preset(&mut self, style: Style, seed: u64) -> Result<Option<Arrangement>> {
        self.stop_audio();
        let has_arr = self
            .current_snapshot()
            .ok()
            .and_then(|s| s.project.active_arrangement_id)
            .is_some();
        if has_arr {
            let arr = self.switch_arrange_style(style, seed)?;
            Ok(Some(arr))
        } else {
            self.active_style = style;
            self.custom_instrumentation = None;
            Ok(None)
        }
    }

    /// Freely enable or disable a backing instrument role (keeping chords intact when already arranged).
    pub fn toggle_backing_instrument(&mut self, role: TrackRole) -> Result<Option<Arrangement>> {
        if !role.is_backing() {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "MelodyGuide cannot be added as a backing instrument",
            ));
        }
        self.stop_audio();
        let mut specs = self.effective_instrumentation();
        if let Some(pos) = specs.iter().position(|s| s.role == role) {
            if specs.len() <= 1 {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    "keep at least one backing instrument",
                ));
            }
            specs.remove(pos);
        } else {
            specs.push(BackingTrackSpec::default_for(role));
            specs.sort_by_key(|s| {
                TrackRole::ALL_BACKING
                    .iter()
                    .position(|&r| r == s.role)
                    .unwrap_or(usize::MAX)
            });
        }
        self.commit_custom_instrumentation(specs)
    }

    /// Switch the timbre voice on an enabled backing instrument (rebuilding only that track when arranged).
    pub fn set_backing_track_timbre(
        &mut self,
        role: TrackRole,
        timbre: TrackTimbre,
    ) -> Result<Option<Arrangement>> {
        if !role.is_backing() || timbre.role() != role {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "selected timbre does not match instrument role",
            ));
        }
        self.stop_audio();
        let mut specs = self.effective_instrumentation();
        if let Some(slot) = specs.iter_mut().find(|s| s.role == role) {
            slot.timbre = timbre;
        } else {
            specs.push(BackingTrackSpec::new(role, timbre));
            specs.sort_by_key(|s| {
                TrackRole::ALL_BACKING
                    .iter()
                    .position(|&r| r == s.role)
                    .unwrap_or(usize::MAX)
            });
        }
        self.commit_custom_instrumentation(specs)
    }

    fn commit_custom_instrumentation(
        &mut self,
        specs: Vec<BackingTrackSpec>,
    ) -> Result<Option<Arrangement>> {
        let rebuilt = self.rebuild_active_tracks(&specs)?;
        self.custom_instrumentation = Some(specs);
        Ok(rebuilt)
    }

    /// Solo or un-solo a backing track inside the active arrangement (`I-01 / I-05`).
    pub fn toggle_backing_track_solo(&mut self, role: TrackRole) -> Result<Arrangement> {
        self.stop_audio();
        let snap = self.current_snapshot()?;
        let arr_id = snap
            .project
            .active_arrangement_id
            .as_deref()
            .ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "no active arrangement")
            })?;
        let (arr, _) =
            self.service
                .toggle_arrangement_track_solo(&snap.project.project_id, arr_id, role)?;
        Ok(arr)
    }

    /// Change harmony color (`Triads` / `PopColor` / `JazzRich`), regenerating immediately if already arranged.
    pub fn set_harmony_flavor(
        &mut self,
        flavor: HarmonyFlavor,
        seed: u64,
    ) -> Result<Option<Arrangement>> {
        self.stop_audio();
        let old = self.harmony_flavor;
        self.harmony_flavor = flavor;
        let has_arr = self
            .current_snapshot()
            .ok()
            .and_then(|s| s.project.active_arrangement_id)
            .is_some();
        if !has_arr {
            return Ok(None);
        }
        match self.regenerate_arrangement(seed) {
            Ok(arr) => Ok(Some(arr)),
            Err(err) => {
                self.harmony_flavor = old;
                Err(err)
            }
        }
    }

    /// Set a single unpinned bar directly to any chosen chord (freezing all exterior bars verbatim).
    pub fn set_bar_chord(&mut self, bar_no: u32, chord: ChordSymbol) -> Result<Arrangement> {
        self.stop_audio();
        if self.pinned_bars.contains(&bar_no) {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                format!("bar {bar_no} is pinned; unpin before changing chord"),
            ));
        }
        let snap = self.current_snapshot()?;
        let mel_id =
            snap.project.active_melody_id.as_deref().ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "no locked melody")
            })?;
        let mel = snap
            .melodies
            .iter()
            .find(|m| m.melody_id() == mel_id)
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "melody missing"))?;
        let parent = snap
            .project
            .active_arrangement_id
            .as_deref()
            .and_then(|aid| snap.arrangements.iter().find(|a| a.arrangement_id == aid))
            .ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "no active arrangement")
            })?;
        let new_id = format!("arr_{}", Uuid::new_v4().simple());
        let updated = set_bar_chord(
            mel,
            parent,
            bar_no,
            chord,
            new_id,
            crate::workflow::creation_time(),
        )?;
        let (committed, _) = self.service.commit_arrangement_variant(
            &snap.project.project_id,
            updated,
            mel.notes(),
        )?;
        Ok(committed)
    }

    /// Curated key-aware chord palette for the active locked melody.
    pub fn chord_palette_for_active(&self) -> Vec<ChordSymbol> {
        let Ok(snap) = self.current_snapshot() else {
            return Vec::new();
        };
        let Some(mid) = snap.project.active_melody_id.as_deref() else {
            return Vec::new();
        };
        let Some(mel) = snap.melodies.iter().find(|m| m.melody_id() == mid) else {
            return Vec::new();
        };
        diatonic_chord_palette(mel, self.harmony_flavor)
    }

    fn rebuild_active_tracks(&mut self, specs: &[BackingTrackSpec]) -> Result<Option<Arrangement>> {
        let Ok(snap) = self.current_snapshot() else {
            return Ok(None);
        };
        let Some(arr_id) = snap.project.active_arrangement_id.as_deref() else {
            return Ok(None);
        };
        let mel_id =
            snap.project.active_melody_id.as_deref().ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "no locked melody")
            })?;
        let mel = snap
            .melodies
            .iter()
            .find(|m| m.melody_id() == mel_id)
            .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "melody missing"))?;
        let parent = snap
            .arrangements
            .iter()
            .find(|a| a.arrangement_id == arr_id)
            .ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "active arrangement missing")
            })?;
        let new_id = format!("arr_{}", Uuid::new_v4().simple());
        let rebuilt = rebuild_arrangement_tracks(
            mel,
            parent,
            specs,
            new_id,
            crate::workflow::creation_time(),
        )?;
        let (committed, _) = self.service.commit_arrangement_variant(
            &snap.project.project_id,
            rebuilt,
            mel.notes(),
        )?;
        Ok(Some(committed))
    }
}

/// True iff two arrangements differ in chord progression, instrumentation/timbre, or note timings/pitches
/// (ignoring subtle velocity-only humanization so "New variation" is always audibly & visually distinct).
pub(crate) fn arrangement_is_distinct(prev: &Arrangement, next: &Arrangement) -> bool {
    if prev.chords.len() != next.chords.len() || prev.tracks.len() != next.tracks.len() {
        return true;
    }
    if prev
        .chords
        .iter()
        .zip(next.chords.iter())
        .any(|(a, b)| a.chord != b.chord)
    {
        return true;
    }
    for (ta, tb) in prev.tracks.iter().zip(next.tracks.iter()) {
        if ta.role != tb.role
            || ta.effective_timbre() != tb.effective_timbre()
            || ta.events.len() != tb.events.len()
        {
            return true;
        }
        if ta.events.iter().zip(tb.events.iter()).any(|(ea, eb)| {
            ea.bar_index != eb.bar_index
                || ea.pitch != eb.pitch
                || ea.onset_tick != eb.onset_tick
                || ea.duration_tick != eb.duration_tick
        }) {
            return true;
        }
    }
    false
}
