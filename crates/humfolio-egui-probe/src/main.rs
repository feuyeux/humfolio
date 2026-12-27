#![forbid(unsafe_code)]

//! WP-03 side-by-side `egui + eframe` review-page comparison probe (`02 §2.1`).
//!
//! Shares the exact `humfolio-core` `ScoreNote` dataset, 30 s / 120 s loads, and 60 Hz frame-time
//! P95 budget (`<= 33.3 ms`) against `humfolio-desktop` (Dioxus Desktop).

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "Display geometry and timing projections use bounded non-negative view measurements."
)]

use std::time::Instant;

use eframe::egui;
use humfolio_core::{KeySignature, Meter, ScoreNote, BRAND_NAME};

struct EguiReviewProbe {
    notes: Vec<ScoreNote>,
    selected: Option<String>,
    show_names: bool,
    zoom: f32,
    scroll_ticks: f32,
    frame_ms_history: Vec<f64>,
    last_frame: Instant,
    duration_secs: u64,
}

impl EguiReviewProbe {
    fn new(secs: u64) -> Self {
        Self {
            notes: build_notes(secs),
            selected: Some("n5".into()),
            show_names: true,
            zoom: 1.0,
            scroll_ticks: 0.0,
            frame_ms_history: Vec::with_capacity(240),
            last_frame: Instant::now(),
            duration_secs: secs,
        }
    }

    fn p95_frame_ms(&self) -> f64 {
        if self.frame_ms_history.is_empty() {
            return 0.0;
        }
        let mut s = self.frame_ms_history.clone();
        s.sort_by(f64::total_cmp);
        s[(s.len() * 95 / 100).min(s.len() - 1)]
    }
}

impl eframe::App for EguiReviewProbe {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let dt_ms = self.last_frame.elapsed().as_secs_f64() * 1000.0;
        self.last_frame = Instant::now();
        if self.frame_ms_history.len() >= 240 {
            self.frame_ms_history.remove(0);
        }
        self.frame_ms_history.push(dt_ms);

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading(format!("{BRAND_NAME} · WP-03 egui Review Probe"));
                if ui.button("Load 30s (60 notes)").clicked() {
                    self.duration_secs = 30;
                    self.notes = build_notes(30);
                }
                if ui.button("Load 120s (240 notes)").clicked() {
                    self.duration_secs = 120;
                    self.notes = build_notes(120);
                }
                ui.checkbox(&mut self.show_names, "Show A-G");
                ui.add(egui::Slider::new(&mut self.zoom, 0.5..=3.0).text("Zoom"));
                ui.label(format!(
                    "{}s · Frame P95: {:.2} ms (budget <= 33.3 ms)",
                    self.duration_secs,
                    self.p95_frame_ms()
                ));
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            let max_tick = self
                .notes
                .last()
                .map(|n| (n.onset_tick + n.duration_tick) as f32)
                .unwrap_or(7680.0);
            ui.add(egui::Slider::new(&mut self.scroll_ticks, 0.0..=max_tick).text("Scroll tick"));

            let (rect, resp) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), 280.0),
                egui::Sense::click(),
            );
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 6.0, egui::Color32::from_rgb(248, 250, 252));

            let visible_span = 7680.0 / self.zoom;
            let v_start = self.scroll_ticks;
            let v_end = v_start + visible_span;
            let bar_ticks = Meter::FourFour.bar_ticks() as f32;

            // Bar grid lines
            let mut b = (v_start / bar_ticks).ceil() * bar_ticks;
            while b <= v_end {
                let x = rect.left() + ((b - v_start) / visible_span) * rect.width();
                painter.line_segment(
                    [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                    egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(203, 213, 225)),
                );
                b += bar_ticks;
            }

            // Visible PitchRoll blocks
            for n in &self.notes {
                let ns = n.onset_tick as f32;
                let ne = (n.onset_tick + n.duration_tick) as f32;
                if ne <= v_start || ns >= v_end {
                    continue;
                }
                let x0 = rect.left() + ((ns.max(v_start) - v_start) / visible_span) * rect.width();
                let x1 = rect.left() + ((ne.min(v_end) - v_start) / visible_span) * rect.width();
                let y = rect.bottom() - 24.0 - f32::from(n.pitch.saturating_sub(55)) * 12.0;
                let nrect = egui::Rect::from_min_max(
                    egui::pos2(x0, y - 9.0),
                    egui::pos2((x1).max(x0 + 8.0), y + 9.0),
                );
                if resp.clicked()
                    && resp
                        .interact_pointer_pos()
                        .is_some_and(|p| nrect.contains(p))
                {
                    self.selected = Some(n.event_id.clone());
                }
                let color = if self.selected.as_deref() == Some(n.event_id.as_str()) {
                    egui::Color32::from_rgb(109, 40, 217)
                } else {
                    egui::Color32::from_rgb(36, 114, 101)
                };
                painter.rect_filled(nrect, 4.0, color);
                if self.show_names {
                    painter.text(
                        nrect.left_center() + egui::vec2(4.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                        KeySignature::C_MAJOR.spell_pitch(n.pitch),
                        egui::FontId::proportional(10.0),
                        egui::Color32::WHITE,
                    );
                }
            }
        });
    }
}

fn build_notes(secs: u64) -> Vec<ScoreNote> {
    (0..(secs * 2) as usize)
        .map(|i| ScoreNote {
            event_id: format!("n{i}"),
            pitch: 60 + ((i % 12) as u8),
            onset_tick: (i as u64) * 240,
            duration_tick: 240,
            source_event_ids: vec![],
            source_frame_range: None,
            spelling_override: None,
            confirmed_doubt: false,
            doubt_reasons: vec![],
        })
        .collect()
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions::default();
    eframe::run_native(
        "Humfolio WP-03 egui Probe",
        options,
        Box::new(|_cc| Ok(Box::new(EguiReviewProbe::new(30)))),
    )
}
