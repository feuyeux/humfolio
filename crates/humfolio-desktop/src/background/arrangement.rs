use super::{invalid, new_req, AppController, JobState, JobTaskKind, Result, StepPage, Uuid};
use crate::arrange_ops::arrangement_is_distinct;
use crate::workflow::creation_time;
use humfolio_core::arrange::{generate_arrangement_with_options, ArrangeOptions, ArrangeParams};
use humfolio_core::{ArrangeDensity, HarmonyFlavor, Melody, ProjectStatus, Style};
use humfolio_project::ArrangeRequest;

impl AppController {
    pub fn start_arrange_async(
        &mut self,
        style: Style,
        seed: u64,
        target: Option<u32>,
        density: ArrangeDensity,
        harmony_flavor: HarmonyFlavor,
    ) -> Result<()> {
        self.require_idle()?;
        let snap = self.current_snapshot()?;
        let p = snap.project;
        // Defer the real lock until the user accepts the computed candidate by
        // letting it finish. Cancellation must never lock an editable draft.
        let draft_id = p
            .active_draft_id
            .filter(|_| p.status == ProjectStatus::Drafted);
        let mel = if let Some(id) = &draft_id {
            let draft = snap
                .drafts
                .iter()
                .find(|d| &d.draft_id == id)
                .ok_or_else(|| invalid("no draft"))?;
            Melody::lock_from_draft(draft, "preview".into(), 0, 0)?
        } else {
            snap.melodies
                .into_iter()
                .find(|m| Some(m.melody_id()) == p.active_melody_id.as_deref())
                .ok_or_else(|| invalid("no locked melody"))?
        };
        let parent = snap
            .arrangements
            .into_iter()
            .find(|a| Some(&a.arrangement_id) == p.active_arrangement_id.as_ref());
        let fixed = if draft_id.is_some() {
            Vec::new()
        } else {
            self.pinned_bars.clone()
        };
        let variation = parent.as_ref().is_some_and(|a| a.style == style);
        let targets = if let Some(bar) = target {
            if fixed.contains(&bar) || !variation {
                return Err(invalid("Cannot replace a pinned or missing bar"));
            }
            vec![bar]
        } else if variation && !fixed.is_empty() {
            let total = parent
                .as_ref()
                .and_then(|p| p.chords.last())
                .map_or(0, |c| c.bar_index);
            let bars: Vec<_> = (1..=total).filter(|b| !fixed.contains(b)).collect();
            if bars.is_empty() {
                return Err(invalid("All bars are pinned"));
            }
            bars
        } else {
            Vec::new()
        };
        let opts = ArrangeOptions {
            density,
            harmony_flavor,
            instrumentation: if self.active_style == style {
                self.custom_instrumentation.clone()
            } else {
                None
            },
        };
        let lead = self.lead_timbre;
        self.schedule(JobTaskKind::Arrange, None, move |control| {
            let reference = parent
                .as_ref()
                .filter(|_| !targets.is_empty() || !fixed.is_empty());
            let mut candidate = None;
            let id = format!("arr_{}", Uuid::new_v4().simple());
            for attempt in 0..8u8 {
                control.checkpoint(10 + attempt * 10)?;
                let next =
                    seed.wrapping_add(u64::from(attempt).wrapping_mul(0x9e37_79b9_7f4a_7c15));
                let arr = generate_arrangement_with_options(
                    &mel,
                    &ArrangeParams {
                        arrangement_id: id.clone(),
                        style,
                        seed: next,
                        fixed_bars: fixed.clone(),
                        target_bars: targets.clone(),
                        parent: reference,
                        created_at: creation_time(),
                    },
                    &opts,
                )?;
                if !variation
                    || parent
                        .as_ref()
                        .is_none_or(|a| arrangement_is_distinct(a, &arr))
                {
                    candidate = Some(arr);
                    break;
                }
                if candidate.is_none() {
                    candidate = Some(arr);
                }
            }
            let mut arr = candidate.ok_or_else(|| invalid("no arrangement candidate"))?;
            arr.lead_timbre = lead;
            let mut request = ArrangeRequest {
                request_id: new_req(),
                base_rev: p.rev,
                melody_id: mel.melody_id().to_owned(),
                style,
                seed: arr.seed,
                fixed_bars: fixed,
                target_bars: targets,
                parent_arrangement_id: reference.map(|a| a.arrangement_id.clone()),
            };
            control.checkpoint(95)?;
            Ok(Box::new(move |app| {
                if let Some(did) = draft_id {
                    let (locked, rev) =
                        app.service
                            .lock_melody(&new_req(), &p.project_id, p.rev, &did)?;
                    locked.verify_unchanged(mel.notes())?;
                    request.base_rev = rev;
                    request.melody_id = locked.melody_id().to_owned();
                    arr.melody_id.clone_from(&request.melody_id);
                }
                let job = app.service.submit_arrange(&p.project_id, request)?;
                let event = app
                    .service
                    .complete_arrange_job(&job.job_id, arr, mel.notes())
                    .inspect_err(|err| {
                        if let Err(e) = app.service.fail_job(&job.job_id, err.code) {
                            app.record_error(&e);
                        }
                    })?;
                if event.state != JobState::Succeeded {
                    return Err(invalid("arrangement superseded"));
                }
                app.active_style = style;
                app.arrange_density = opts.density;
                app.harmony_flavor = opts.harmony_flavor;
                app.custom_instrumentation = opts.instrumentation;
                if target.is_none() {
                    app.variation_counter = if variation {
                        app.variation_counter.saturating_add(1)
                    } else {
                        1
                    };
                }
                app.step = StepPage::Arrange;
                app.refresh_playback()?;
                Ok(id)
            }))
        })
    }
}
