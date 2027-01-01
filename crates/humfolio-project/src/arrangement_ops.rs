#![forbid(unsafe_code)]

//! Transactional arrangement mixing, favoriting, chord-variant commits, and locked melody version
//! switching on `ProjectService` (`01 R07 / R08 / I-01 / I-05`).

use humfolio_core::{
    Arrangement, ErrorCode, HumfolioError, ProjectStatus, Result, ScoreNote, TrackRole, TrackTimbre,
};

use crate::service::{ensure_state_allows, now_secs, ProjectService};

impl ProjectService {
    /// Change only the instrument used to render the immutable melody.
    pub fn set_lead_timbre(
        &mut self,
        project_id: &str,
        timbre: humfolio_core::LeadTimbre,
    ) -> Result<()> {
        self.update_project(project_id, |lp| {
            ensure_state_allows(lp.project.status, &[ProjectStatus::Locked], "SetLeadTimbre")?;
            let arr = lp
                .project
                .active_arrangement_id
                .as_ref()
                .and_then(|id| lp.arrangements.get_mut(id))
                .ok_or_else(|| {
                    HumfolioError::new(ErrorCode::InvalidTransition, "no active arrangement")
                })?;
            arr.lead_timbre = timbre;
            lp.project.rev += 1;
            lp.project.updated_at = now_secs();
            Ok(())
        })
    }

    /// Store pin changes with the selected arrangement. Chord flags mirror fixed_bars
    /// for readers of the original serialized format.
    pub fn toggle_bar_pin(&mut self, project_id: &str, bar: u32) -> Result<Vec<u32>> {
        self.update_project(project_id, |lp| {
            ensure_state_allows(lp.project.status, &[ProjectStatus::Locked], "ToggleBarPin")?;
            let arr = lp
                .project
                .active_arrangement_id
                .as_ref()
                .and_then(|id| lp.arrangements.get_mut(id))
                .ok_or_else(|| {
                    HumfolioError::new(ErrorCode::InvalidTransition, "no active arrangement")
                })?;
            if !arr.chords.iter().any(|slot| slot.bar_index == bar) {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    "unknown bar",
                ));
            }
            let pinned = !arr.fixed_bars.contains(&bar);
            if pinned {
                arr.fixed_bars.push(bar);
                arr.fixed_bars.sort_unstable();
            } else {
                arr.fixed_bars.retain(|b| *b != bar);
            }
            for slot in arr.chords.iter_mut().filter(|slot| slot.bar_index == bar) {
                slot.fixed = pinned;
            }
            lp.project.rev += 1;
            lp.project.updated_at = now_secs();
            Ok(arr.fixed_bars.clone())
        })
    }

    /// Toggle mute on a backing track inside `arrangement_id` without altering locked melody (`I-01 / I-05`).
    pub fn toggle_arrangement_track_mute(
        &mut self,
        project_id: &str,
        arrangement_id: &str,
        role: TrackRole,
    ) -> Result<(Arrangement, u64)> {
        if !role.is_backing() {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "MelodyGuide is never part of backing track mixer",
            ));
        }
        self.update_project(project_id, |lp| {
            ensure_state_allows(
                lp.project.status,
                &[ProjectStatus::Locked],
                "ToggleTrackMute",
            )?;
            let arr = lp.arrangements.get_mut(arrangement_id).ok_or_else(|| {
                HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!("arrangement '{arrangement_id}' not found"),
                )
            })?;
            let track = arr
                .tracks
                .iter_mut()
                .find(|t| t.role == role)
                .ok_or_else(|| {
                    HumfolioError::new(
                        ErrorCode::InvalidTransition,
                        format!("track {role:?} not present in arrangement"),
                    )
                })?;
            track.muted = !track.muted;
            lp.project.rev += 1;
            lp.project.updated_at = now_secs();
            Ok((arr.clone(), lp.project.rev))
        })
    }

    /// Toggle solo on a backing track: isolates `role`, or restores all tracks if already soloed (`I-01 / I-05`).
    pub fn toggle_arrangement_track_solo(
        &mut self,
        project_id: &str,
        arrangement_id: &str,
        role: TrackRole,
    ) -> Result<(Arrangement, u64)> {
        if !role.is_backing() {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "MelodyGuide is never part of backing track mixer",
            ));
        }
        self.update_project(project_id, |lp| {
            ensure_state_allows(
                lp.project.status,
                &[ProjectStatus::Locked],
                "ToggleTrackSolo",
            )?;
            let arr = lp.arrangements.get_mut(arrangement_id).ok_or_else(|| {
                HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!("arrangement '{arrangement_id}' not found"),
                )
            })?;
            if !arr.tracks.iter().any(|t| t.role == role) {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!("track {role:?} not present in arrangement"),
                ));
            }
            let already_solo = arr.tracks.iter().filter(|t| t.role.is_backing()).all(|t| {
                if t.role == role {
                    !t.muted
                } else {
                    t.muted
                }
            });
            for track in arr.tracks.iter_mut().filter(|t| t.role.is_backing()) {
                track.muted = if already_solo {
                    false
                } else {
                    track.role != role
                };
            }
            lp.project.rev += 1;
            lp.project.updated_at = now_secs();
            Ok((arr.clone(), lp.project.rev))
        })
    }

    /// Update the timbre patch on an existing backing track (`I-01 / I-05`).
    pub fn set_arrangement_track_timbre(
        &mut self,
        project_id: &str,
        arrangement_id: &str,
        role: TrackRole,
        timbre: TrackTimbre,
    ) -> Result<(Arrangement, u64)> {
        if !role.is_backing() || timbre.role() != role {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "track timbre does not match backing track role",
            ));
        }
        self.update_project(project_id, |lp| {
            ensure_state_allows(
                lp.project.status,
                &[ProjectStatus::Locked],
                "SetTrackTimbre",
            )?;
            let arr = lp.arrangements.get_mut(arrangement_id).ok_or_else(|| {
                HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!("arrangement '{arrangement_id}' not found"),
                )
            })?;
            let track = arr
                .tracks
                .iter_mut()
                .find(|t| t.role == role)
                .ok_or_else(|| {
                    HumfolioError::new(
                        ErrorCode::InvalidTransition,
                        format!("track {role:?} not present in arrangement"),
                    )
                })?;
            track.timbre = Some(timbre);
            lp.project.rev += 1;
            lp.project.updated_at = now_secs();
            Ok((arr.clone(), lp.project.rev))
        })
    }

    /// Set gain in dB (clamped `-24.0..=+6.0`) on a backing track (`I-01 / I-05`).
    pub fn set_arrangement_track_gain(
        &mut self,
        project_id: &str,
        arrangement_id: &str,
        role: TrackRole,
        gain_db: f32,
    ) -> Result<(Arrangement, u64)> {
        if !role.is_backing() {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "MelodyGuide is never part of backing track mixer",
            ));
        }
        if !gain_db.is_finite() {
            return Err(HumfolioError::new(
                ErrorCode::InvalidTransition,
                "track gain must be finite",
            ));
        }
        self.update_project(project_id, |lp| {
            ensure_state_allows(lp.project.status, &[ProjectStatus::Locked], "SetTrackGain")?;
            let arr = lp.arrangements.get_mut(arrangement_id).ok_or_else(|| {
                HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!("arrangement '{arrangement_id}' not found"),
                )
            })?;
            let track = arr
                .tracks
                .iter_mut()
                .find(|t| t.role == role)
                .ok_or_else(|| {
                    HumfolioError::new(
                        ErrorCode::InvalidTransition,
                        format!("track {role:?} not present in arrangement"),
                    )
                })?;
            track.gain_db = gain_db.clamp(-24.0, 6.0);
            lp.project.rev += 1;
            lp.project.updated_at = now_secs();
            Ok((arr.clone(), lp.project.rev))
        })
    }

    /// Toggle favorite marker on an arrangement for quick A/B recall (`01 R08`).
    pub fn toggle_arrangement_favorite(
        &mut self,
        project_id: &str,
        arrangement_id: &str,
    ) -> Result<(Arrangement, u64)> {
        self.update_project(project_id, |lp| {
            ensure_state_allows(
                lp.project.status,
                &[ProjectStatus::Locked],
                "ToggleFavorite",
            )?;
            let arr = lp.arrangements.get_mut(arrangement_id).ok_or_else(|| {
                HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!("arrangement '{arrangement_id}' not found"),
                )
            })?;
            arr.favorited = !arr.favorited;
            lp.project.rev += 1;
            lp.project.updated_at = now_secs();
            Ok((arr.clone(), lp.project.rev))
        })
    }

    /// Switch the active arrangement (and align active melody version) without mutating any melody (`I-01`).
    pub fn select_active_arrangement(
        &mut self,
        project_id: &str,
        arrangement_id: &str,
    ) -> Result<u64> {
        self.update_project(project_id, |lp| {
            let melody_id = lp
                .arrangements
                .get(arrangement_id)
                .ok_or_else(|| {
                    HumfolioError::new(
                        ErrorCode::InvalidTransition,
                        format!("arrangement '{arrangement_id}' not found"),
                    )
                })?
                .melody_id
                .clone();
            lp.project.status = ProjectStatus::Locked;
            lp.project
                .selected_arrangements
                .insert(melody_id.clone(), arrangement_id.to_string());
            lp.project.active_melody_id = Some(melody_id);
            lp.project.active_arrangement_id = Some(arrangement_id.to_string());
            lp.project.rev += 1;
            lp.project.updated_at = now_secs();
            Ok(lp.project.rev)
        })
    }

    /// Switch between locked melody versions (`v1 / v2`, `01 R07 / I-01`) and restore the last selected arrangement.
    pub fn select_active_melody(&mut self, project_id: &str, melody_id: &str) -> Result<u64> {
        self.update_project(project_id, |lp| {
            if !lp.melodies.contains_key(melody_id) {
                return Err(HumfolioError::new(
                    ErrorCode::InvalidTransition,
                    format!("melody '{melody_id}' not found"),
                ));
            }
            let matching_arr = lp
                .project
                .selected_arrangements
                .get(melody_id)
                .filter(|id| {
                    lp.arrangements
                        .get(*id)
                        .is_some_and(|a| a.melody_id == melody_id)
                })
                .cloned()
                .or_else(|| {
                    lp.arrangements
                        .values()
                        .filter(|a| a.melody_id == melody_id)
                        .max_by(|a, b| {
                            a.created_at
                                .cmp(&b.created_at)
                                .then_with(|| a.arrangement_id.cmp(&b.arrangement_id))
                        })
                        .map(|a| a.arrangement_id.clone())
                });
            lp.project.status = ProjectStatus::Locked;
            lp.project.active_melody_id = Some(melody_id.to_string());
            lp.project.active_arrangement_id = matching_arr;
            lp.project.rev += 1;
            lp.project.updated_at = now_secs();
            Ok(lp.project.rev)
        })
    }

    /// Commit an arrangement variant (such as single-bar alternative chord swap) after enforcing `I-01`.
    pub fn commit_arrangement_variant(
        &mut self,
        project_id: &str,
        arrangement: Arrangement,
        verified_melody_notes: &[ScoreNote],
    ) -> Result<(Arrangement, u64)> {
        self.update_project(project_id, |lp| {
            ensure_state_allows(
                lp.project.status,
                &[ProjectStatus::Locked],
                "CommitArrangementVariant",
            )?;
            let melody = lp.melodies.get(&arrangement.melody_id).ok_or_else(|| {
                HumfolioError::new(ErrorCode::InvalidTransition, "arrangement melody missing")
            })?;
            melody.verify_unchanged(verified_melody_notes)?;
            let arr_id = arrangement.arrangement_id.clone();
            lp.project
                .selected_arrangements
                .insert(arrangement.melody_id.clone(), arr_id.clone());
            lp.arrangements.insert(arr_id.clone(), arrangement.clone());
            lp.project.active_arrangement_id = Some(arr_id);
            lp.project.rev += 1;
            lp.project.updated_at = now_secs();
            Ok((arrangement, lp.project.rev))
        })
    }
}
