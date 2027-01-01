#![forbid(unsafe_code)]
//! Keep the high-frequency playback clock out of the root render dependency set.
#![expect(
    clippy::cast_precision_loss,
    reason = "Bounded score ticks are safely representable as f64 coordinates."
)]
use dioxus::prelude::*;

#[derive(Clone, Copy)]
pub struct FrameClock(pub Signal<(f64, Option<u64>)>);

#[component]
pub fn Playhead(range: (u64, u64), left: f64, width: f64, total: f64) -> Element {
    let clock = use_context::<FrameClock>();
    let (_, tick) = *clock.0.read();
    let Some(tick) = tick.filter(|t| (range.0..=range.1).contains(t)) else {
        return rsx! {};
    };
    let pct = ((left + width * (tick - range.0) as f64 / (range.1 - range.0).max(1) as f64)
        / total.max(1.0)
        * 100.0)
        .clamp(0.0, 100.0);
    rsx! {span{class:"sheet-cursor",style:"left:{pct:.4}%",aria_hidden:"true"}}
}

#[component]
pub fn PlaybackTime() -> Element {
    let clock = use_context::<FrameClock>();
    let (seconds, _) = *clock.0.read();
    rsx! {span{" · {seconds:.1}s"}}
}

/// Single-entry cache per visible score layer. Invalidation follows revision,
/// viewport, language and local selections rather than elapsed playback time.
pub struct Layer<T>(Option<(String, T)>);
impl<T> Default for Layer<T> {
    fn default() -> Self {
        Self(None)
    }
}
impl<T: Clone> Layer<T> {
    pub fn get(&mut self, key: String, render: impl FnOnce() -> T) -> T {
        if let Some((last, value)) = &self.0 {
            if *last == key {
                return value.clone();
            }
        }
        let value = render();
        self.0 = Some((key, value.clone()));
        value
    }
}

#[derive(Default)]
pub struct StaticLayers {
    pub timeline: Layer<String>,
    pub staff: Layer<String>,
    pub score: Layer<String>,
    pub palette: Layer<Vec<humfolio_core::ChordSymbol>>,
}
