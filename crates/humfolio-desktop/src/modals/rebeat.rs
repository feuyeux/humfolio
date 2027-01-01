//! Draft beat correction. Wall-clock taps only establish elapsed intervals.
//! Preview against an isolated editor before sending one atomic command.
use std::{collections::BTreeMap, time::Instant};

use dioxus::prelude::*;
use humfolio_audio::AuditionSource;
use humfolio_core::{
    edit::ConflictChoice, BeatAnchor, Draft, DraftEditor, EditOp, ErrorCode, HumfolioError, Locale,
    OverlapResolution, Result, SAMPLE_RATE, TICKS_PER_QUARTER,
};
use humfolio_desktop::AppController;

use super::ScoreSettings;

#[derive(Default)]
struct Correction {
    taps: Vec<Instant>,
    choices: BTreeMap<String, ConflictChoice>,
    scope: Option<(ScoreSettings, String, String, u64)>,
    conflict: Option<String>,
    message: String,
    ready: Option<EditOp>,
}

fn anchors(draft: &Draft, pickup: u64, taps: &[Instant]) -> Result<Vec<BeatAnchor>> {
    let invalid = || {
        HumfolioError::new(
            ErrorCode::InvalidBeatMap,
            "Tap at least four quarter beats at 50–180 BPM.",
        )
    };
    if taps.len() < 4
        || taps
            .windows(2)
            .any(|p| !(330..=1200).contains(&p[1].saturating_duration_since(p[0]).as_millis()))
    {
        return Err(invalid());
    }
    let origin = draft
        .notes
        .iter()
        .find_map(|note| note.source_frame_range)
        .ok_or_else(invalid)?
        .0;
    let mut beats = Vec::with_capacity(taps.len() + 1);
    let elapsed = |t: Instant| {
        u64::try_from(t.duration_since(taps[0]).as_micros() * u128::from(SAMPLE_RATE) / 1_000_000)
            .unwrap_or(u64::MAX)
    };
    let downbeat = origin + elapsed(taps[1]) * pickup / TICKS_PER_QUARTER;
    if pickup > 0 {
        beats.push(BeatAnchor {
            tick: 0,
            frame: origin,
        });
    }
    for (i, &time) in taps.iter().enumerate() {
        beats.push(BeatAnchor {
            tick: pickup + i as u64 * TICKS_PER_QUARTER,
            frame: downbeat + elapsed(time),
        });
    }
    Ok(beats)
}

fn current_draft(ctrl: &AppController) -> Result<Draft> {
    let snapshot = ctrl.current_snapshot()?;
    snapshot
        .drafts
        .into_iter()
        .find(|d| Some(&d.draft_id) == snapshot.project.active_draft_id.as_ref())
        .ok_or_else(|| HumfolioError::new(ErrorCode::InvalidTransition, "No active draft"))
}

impl Correction {
    fn preview(
        &mut self,
        ctrl: &AppController,
        settings: ScoreSettings,
        locale: Locale,
    ) -> Result<()> {
        self.ready = None;
        self.conflict = None;
        let draft = current_draft(ctrl)?;
        if !self.is_current(&draft, settings) {
            self.choices.clear();
            self.scope = Some((
                settings,
                draft.project_id.clone(),
                draft.draft_id.clone(),
                draft.draft_rev,
            ));
        }
        let mut op = settings.edit(OverlapResolution::PerConflict(self.choices.clone()));
        if let EditOp::RebeatCommit {
            anchors: points, ..
        } = &mut op
        {
            *points = anchors(&draft, settings.pickup_ticks, &self.taps)?;
        }
        let mut editor = DraftEditor::new(draft.clone());
        editor.apply(op.clone())?;
        let mut changes = draft
            .notes
            .iter()
            .zip(&editor.draft().notes)
            .filter(|(a, b)| a != b);
        let summary = changes
            .clone()
            .take(3)
            .map(|(a, b)| {
                format!(
                    "{} · {}+{} → {}+{}",
                    a.event_id, a.onset_tick, a.duration_tick, b.onset_tick, b.duration_tick
                )
            })
            .collect::<Vec<_>>()
            .join(" / ");
        let count = changes.by_ref().count();
        let bpm = editor.draft().bpm;
        self.message = if locale == Locale::Zh {
            format!("将调整 {count} 个音符，{bpm} BPM。起点 + 时值（tick） {summary}")
        } else {
            format!("{count} changes, {bpm} BPM. Start + length (ticks) {summary}")
        };
        self.ready = Some(op);
        Ok(())
    }

    fn decide(
        &mut self,
        ctrl: &AppController,
        settings: ScoreSettings,
        locale: Locale,
        choice: Option<ConflictChoice>,
    ) {
        if let Some((id, action)) = self.conflict.take().zip(choice) {
            self.choices.insert(id, action);
        }
        if let Err(e) = self.preview(ctrl, settings, locale) {
            if e.code == ErrorCode::NoteOverlap {
                self.conflict = e.related_event_ids.first().cloned();
                if locale == Locale::Zh {
                    self.message = format!(
                        "音符 {} 重叠。若前音已手改或无法缩短，请跳过此处。",
                        e.related_event_ids.join(" / ")
                    );
                    return;
                }
            } else if locale == Locale::Zh && e.code == ErrorCode::InvalidBeatMap {
                self.message =
                    "请从第一强拍开始，以每分钟 50–180 拍连续点拍至少四次，保持在录音范围内。"
                        .into();
                return;
            }
            self.message = e.message;
        }
    }

    fn is_current(&self, draft: &Draft, settings: ScoreSettings) -> bool {
        self.scope.as_ref().is_some_and(|(old, pid, id, rev)| {
            *old == settings
                && pid == &draft.project_id
                && id == &draft.draft_id
                && *rev == draft.draft_rev
        })
    }

    fn commit(&mut self, ctrl: &mut AppController, settings: ScoreSettings) -> Result<u64> {
        if self.taps.is_empty() {
            return ctrl.apply_edit(settings.edit(OverlapResolution::PauseOnConflict));
        }
        let draft = current_draft(ctrl)?;
        let current = self.is_current(&draft, settings);
        let Some(op) = self.ready.take().filter(|_| current) else {
            return Err(HumfolioError::new(
                ErrorCode::StaleRev,
                "Preview changes again",
            ));
        };
        ctrl.apply_edit(op)
    }
}

#[component]
pub(super) fn RebeatActions(
    mut ctrl: Signal<AppController>,
    mut status_msg: Signal<String>,
    mut pending_score: Signal<Option<ScoreSettings>>,
    settings: ScoreSettings,
    locale: Locale,
) -> Element {
    let zh = locale == Locale::Zh;
    let has_vocal = ctrl.read().active_prepared_clip.is_some();
    let mut correction = use_signal(Correction::default);
    let count = correction.read().taps.len();
    let ready = correction.read().ready.is_some()
        && correction
            .read()
            .scope
            .as_ref()
            .is_some_and(|(old, ..)| *old == settings);
    let text = correction.read().message.clone();
    let conflict = correction.read().conflict.is_some();
    rsx! {
        if has_vocal {
            p { class: "muted",
                if zh {"可选。跟随原声，从第一强拍开始每拍点一次。至少点四次，只重排点拍覆盖的完整音符，手改保留。"}
                else {"Optional. Tap each quarter from beat one at least four times. Only fully covered notes move. Manual edits stay fixed."}
            }
            div { class: "controls",
                button {
                    onclick: move |_| {
                        let mut c = ctrl.write();
                        if c.is_playing_audio() {
                            c.stop_audio();
                        } else if let Err(e) = c.play_audible_preview(AuditionSource::VocalRaw) {
                            correction.write().message = e.message;
                        }
                    },
                    if zh {"原声 / 停止"} else {"Original / Stop"}
                }
                button {
                    onclick: move |_| {
                        let mut state = correction.write();
                        state.taps.push(Instant::now());
                        state.ready = None;
                        state.conflict = None;
                        state.choices.clear();
                        state.message.clear();
                    },
                    if zh {"点拍 × {count}"} else {"Tap × {count}"}
                }
                button { disabled: count < 4,
                    onclick: move |_| correction.write().decide(&ctrl.read(), settings, locale, None),
                    if zh {"预览重排"} else {"Preview"}
                }
                button { onclick: move |_| correction.set(Correction::default()), if zh {"重置"} else {"Reset"} }
            }
            if conflict {
                div { class: "controls",
                    button {
                        onclick: move |_| correction.write().decide(&ctrl.read(), settings, locale, Some(ConflictChoice::Shorten)),
                        if zh {"缩短前音"} else {"Shorten previous"}
                    }
                    button {
                        onclick: move |_| correction.write().decide(&ctrl.read(), settings, locale, Some(ConflictChoice::Skip)),
                        if zh {"跳过这处重排"} else {"Skip this pair"}
                    }
                }
            }
        }
        if !text.is_empty() {
            p { class: "muted", role: "status", "{text}" }
        }
        div { class: "controls",
            button { class: "primary", disabled: count > 0 && !ready,
                onclick: move |_| {
                    let result = correction.write().commit(&mut ctrl.write(), settings);
                    match result {
                        Ok(_) => {
                            pending_score.set(None);
                            status_msg.set(String::new());
                        }
                        Err(e) => correction.write().message = e.message,
                    }
                },
                if zh {"应用"} else {"Apply"}
            }
            button { onclick: move |_| pending_score.set(None), if zh {"关闭"} else {"Close"} }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use humfolio_core::{KeySignature, Meter};
    use std::time::Duration;

    #[test]
    fn preview_is_read_only_and_stale_beats_cannot_overwrite_a_new_edit() -> Result<()> {
        let tmp = tempfile::tempdir().unwrap();
        let dir = humfolio_project::DataDir::at(tmp.path().join("local"))?;
        let mut app = AppController::open(dir, vec![])?;
        app.load_builtin_demo()?;
        let draft = current_draft(&app)?;
        let settings = ScoreSettings {
            meter: Meter::ThreeFour,
            key_sig: KeySignature::C_MAJOR,
            pickup_ticks: 0,
        };
        let first = Instant::now();
        let mut trial = Correction {
            taps: (0..=4)
                .map(|i| first + Duration::from_millis(625 * i))
                .collect(),
            ..Default::default()
        };
        let map = anchors(&draft, 240, &trial.taps)?;
        assert_eq!(
            map[1],
            BeatAnchor {
                tick: 240,
                frame: 15000
            }
        );
        assert!(anchors(&draft, 0, &trial.taps[..3]).is_err());
        trial.preview(&app, settings, Locale::En)?;
        assert_eq!(current_draft(&app)?, draft);
        app.apply_edit(EditOp::ShiftPitch {
            event_id: draft.notes[0].event_id.clone(),
            semitones: 1,
        })?;
        assert_eq!(
            trial.commit(&mut app, settings).unwrap_err().code,
            ErrorCode::StaleRev
        );
        let edited = current_draft(&app)?;
        trial.preview(&app, settings, Locale::En)?;
        trial.commit(&mut app, settings)?;
        assert_eq!(current_draft(&app)?.meter, Meter::ThreeFour);
        app.apply_edit(EditOp::Undo)?;
        let restored = current_draft(&app)?;
        assert_eq!(restored.notes, edited.notes);
        assert_eq!(restored.meter, edited.meter);
        Ok(())
    }
}
