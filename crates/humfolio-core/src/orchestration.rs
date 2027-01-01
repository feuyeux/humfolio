#![forbid(unsafe_code)]

//! Orchestration choices: harmony color, per-track backing timbres, and style defaults.

use serde::{Deserialize, Serialize};

use crate::{Style, TrackRole};

/// Harmonic richness mode for whole-phrase chord selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarmonyFlavor {
    /// Pure diatonic triads (classic, direct, low-clash).
    Triads,
    /// Modern pop harmony (triads with tasteful 7th and sus2/sus4 colorings).
    #[default]
    PopColor,
    /// Rich ballad/jazz harmony (maj7, m7, dom7, and colorful extensions).
    JazzRich,
}

impl HarmonyFlavor {
    pub const ALL: [Self; 3] = [Self::Triads, Self::PopColor, Self::JazzRich];
}

/// Selectable instrument timbre / patch for any backing track role.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackTimbre {
    // Piano
    GrandPiano,
    BrightPiano,
    // Keyboard
    RhodesEp,
    FmEp,
    WarmOrgan,
    // Guitar
    SteelGuitar,
    NylonGuitar,
    CleanElectric,
    // Strings
    StringEnsemble,
    SlowStrings,
    PizzicatoStrings,
    // Pad
    WarmPad,
    DreamPad,
    ChoirPad,
    // Pluck
    OrchestralHarp,
    Celesta,
    Marimba,
    // Bass
    FingerBass,
    AcousticBass,
    SynthBass,
    // Drums
    PopKit,
    SoftBrushKit,
    ElectronicKit,
}

impl TrackTimbre {
    /// Default timbre for a given `TrackRole`.
    pub const fn default_for_role(role: TrackRole) -> Self {
        match role {
            TrackRole::MelodyGuide | TrackRole::Piano => Self::GrandPiano,
            TrackRole::Keyboard => Self::RhodesEp,
            TrackRole::Guitar => Self::SteelGuitar,
            TrackRole::Strings => Self::StringEnsemble,
            TrackRole::Pad => Self::WarmPad,
            TrackRole::Pluck => Self::OrchestralHarp,
            TrackRole::Bass => Self::FingerBass,
            TrackRole::Drums => Self::PopKit,
        }
    }

    /// All selectable timbres belonging to a backing `TrackRole`.
    pub const fn options_for_role(role: TrackRole) -> &'static [Self] {
        match role {
            TrackRole::MelodyGuide | TrackRole::Piano => &[Self::GrandPiano, Self::BrightPiano],
            TrackRole::Keyboard => &[Self::RhodesEp, Self::FmEp, Self::WarmOrgan],
            TrackRole::Guitar => &[Self::SteelGuitar, Self::NylonGuitar, Self::CleanElectric],
            TrackRole::Strings => &[
                Self::StringEnsemble,
                Self::SlowStrings,
                Self::PizzicatoStrings,
            ],
            TrackRole::Pad => &[Self::WarmPad, Self::DreamPad, Self::ChoirPad],
            TrackRole::Pluck => &[Self::OrchestralHarp, Self::Celesta, Self::Marimba],
            TrackRole::Bass => &[Self::FingerBass, Self::AcousticBass, Self::SynthBass],
            TrackRole::Drums => &[Self::PopKit, Self::SoftBrushKit, Self::ElectronicKit],
        }
    }

    /// Canonical `TrackRole` owning this timbre.
    pub const fn role(self) -> TrackRole {
        match self {
            Self::GrandPiano | Self::BrightPiano => TrackRole::Piano,
            Self::RhodesEp | Self::FmEp | Self::WarmOrgan => TrackRole::Keyboard,
            Self::SteelGuitar | Self::NylonGuitar | Self::CleanElectric => TrackRole::Guitar,
            Self::StringEnsemble | Self::SlowStrings | Self::PizzicatoStrings => TrackRole::Strings,
            Self::WarmPad | Self::DreamPad | Self::ChoirPad => TrackRole::Pad,
            Self::OrchestralHarp | Self::Celesta | Self::Marimba => TrackRole::Pluck,
            Self::FingerBass | Self::AcousticBass | Self::SynthBass => TrackRole::Bass,
            Self::PopKit | Self::SoftBrushKit | Self::ElectronicKit => TrackRole::Drums,
        }
    }

    /// Standard General MIDI program number (0..=127) for SoundFont and MIDI export.
    pub const fn gm_program(self) -> u8 {
        match self {
            Self::GrandPiano => 0,        // Acoustic Grand Piano
            Self::BrightPiano => 1,       // Bright Acoustic Piano
            Self::RhodesEp => 4,          // Electric Piano 1
            Self::FmEp => 5,              // Electric Piano 2
            Self::WarmOrgan => 16,        // Drawbar Organ
            Self::SteelGuitar => 25,      // Acoustic Guitar (steel)
            Self::NylonGuitar => 24,      // Acoustic Guitar (nylon)
            Self::CleanElectric => 27,    // Electric Guitar (clean)
            Self::StringEnsemble => 48,   // String Ensemble 1
            Self::SlowStrings => 49,      // String Ensemble 2
            Self::PizzicatoStrings => 45, // Pizzicato Strings
            Self::WarmPad => 89,          // Pad 2 (warm)
            Self::DreamPad => 88,         // Pad 1 (new age)
            Self::ChoirPad => 52,         // Choir Aahs
            Self::OrchestralHarp => 46,   // Orchestral Harp
            Self::Celesta => 8,           // Celesta
            Self::Marimba => 12,          // Marimba
            Self::FingerBass => 33,       // Electric Bass (finger)
            Self::AcousticBass => 32,     // Acoustic Bass
            Self::SynthBass => 38,        // Synth Bass 1
            Self::PopKit => 0,            // Standard Kit (ch 10)
            Self::SoftBrushKit => 40,     // Brush Kit (ch 10)
            Self::ElectronicKit => 25,    // TR-808 / Electronic Kit (ch 10)
        }
    }

    /// Stable machine code for UI selects and serialization helpers.
    pub const fn code(self) -> &'static str {
        match self {
            Self::GrandPiano => "grand_piano",
            Self::BrightPiano => "bright_piano",
            Self::RhodesEp => "rhodes_ep",
            Self::FmEp => "fm_ep",
            Self::WarmOrgan => "warm_organ",
            Self::SteelGuitar => "steel_guitar",
            Self::NylonGuitar => "nylon_guitar",
            Self::CleanElectric => "clean_electric",
            Self::StringEnsemble => "string_ensemble",
            Self::SlowStrings => "slow_strings",
            Self::PizzicatoStrings => "pizzicato_strings",
            Self::WarmPad => "warm_pad",
            Self::DreamPad => "dream_pad",
            Self::ChoirPad => "choir_pad",
            Self::OrchestralHarp => "orchestral_harp",
            Self::Celesta => "celesta",
            Self::Marimba => "marimba",
            Self::FingerBass => "finger_bass",
            Self::AcousticBass => "acoustic_bass",
            Self::SynthBass => "synth_bass",
            Self::PopKit => "pop_kit",
            Self::SoftBrushKit => "soft_brush_kit",
            Self::ElectronicKit => "electronic_kit",
        }
    }

    /// Parse a timbre code, returning `None` if unknown.
    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "grand_piano" => Some(Self::GrandPiano),
            "bright_piano" => Some(Self::BrightPiano),
            "rhodes_ep" => Some(Self::RhodesEp),
            "fm_ep" => Some(Self::FmEp),
            "warm_organ" => Some(Self::WarmOrgan),
            "steel_guitar" => Some(Self::SteelGuitar),
            "nylon_guitar" => Some(Self::NylonGuitar),
            "clean_electric" => Some(Self::CleanElectric),
            "string_ensemble" => Some(Self::StringEnsemble),
            "slow_strings" => Some(Self::SlowStrings),
            "pizzicato_strings" => Some(Self::PizzicatoStrings),
            "warm_pad" => Some(Self::WarmPad),
            "dream_pad" => Some(Self::DreamPad),
            "choir_pad" => Some(Self::ChoirPad),
            "orchestral_harp" => Some(Self::OrchestralHarp),
            "celesta" => Some(Self::Celesta),
            "marimba" => Some(Self::Marimba),
            "finger_bass" => Some(Self::FingerBass),
            "acoustic_bass" => Some(Self::AcousticBass),
            "synth_bass" => Some(Self::SynthBass),
            "pop_kit" => Some(Self::PopKit),
            "soft_brush_kit" => Some(Self::SoftBrushKit),
            "electronic_kit" => Some(Self::ElectronicKit),
            _ => None,
        }
    }
}

/// One user-selected backing instrument track specification (`role` + chosen `timbre`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackingTrackSpec {
    pub role: TrackRole,
    pub timbre: TrackTimbre,
}

impl BackingTrackSpec {
    pub const fn new(role: TrackRole, timbre: TrackTimbre) -> Self {
        Self { role, timbre }
    }

    pub const fn default_for(role: TrackRole) -> Self {
        Self {
            role,
            timbre: TrackTimbre::default_for_role(role),
        }
    }
}

/// Default curated backing band for each quick-start `Style` preset.
pub fn default_instrumentation_for_style(style: Style) -> Vec<BackingTrackSpec> {
    match style {
        Style::PianoBallad => vec![BackingTrackSpec::new(
            TrackRole::Piano,
            TrackTimbre::GrandPiano,
        )],
        Style::LightPop => vec![
            BackingTrackSpec::new(TrackRole::Keyboard, TrackTimbre::RhodesEp),
            BackingTrackSpec::new(TrackRole::Bass, TrackTimbre::FingerBass),
            BackingTrackSpec::new(TrackRole::Drums, TrackTimbre::PopKit),
        ],
        Style::AcousticGuitar => vec![
            BackingTrackSpec::new(TrackRole::Guitar, TrackTimbre::SteelGuitar),
            BackingTrackSpec::new(TrackRole::Bass, TrackTimbre::AcousticBass),
            BackingTrackSpec::new(TrackRole::Strings, TrackTimbre::SlowStrings),
        ],
        Style::WarmStrings => vec![
            BackingTrackSpec::new(TrackRole::Piano, TrackTimbre::GrandPiano),
            BackingTrackSpec::new(TrackRole::Strings, TrackTimbre::StringEnsemble),
            BackingTrackSpec::new(TrackRole::Bass, TrackTimbre::AcousticBass),
        ],
        Style::CityPop => vec![
            BackingTrackSpec::new(TrackRole::Keyboard, TrackTimbre::FmEp),
            BackingTrackSpec::new(TrackRole::Guitar, TrackTimbre::CleanElectric),
            BackingTrackSpec::new(TrackRole::Pad, TrackTimbre::DreamPad),
            BackingTrackSpec::new(TrackRole::Bass, TrackTimbre::SynthBass),
            BackingTrackSpec::new(TrackRole::Drums, TrackTimbre::ElectronicKit),
        ],
        Style::JazzLounge => vec![
            BackingTrackSpec::new(TrackRole::Piano, TrackTimbre::GrandPiano),
            BackingTrackSpec::new(TrackRole::Keyboard, TrackTimbre::RhodesEp),
            BackingTrackSpec::new(TrackRole::Bass, TrackTimbre::AcousticBass),
            BackingTrackSpec::new(TrackRole::Drums, TrackTimbre::SoftBrushKit),
        ],
        Style::Cinematic => vec![
            BackingTrackSpec::new(TrackRole::Piano, TrackTimbre::GrandPiano),
            BackingTrackSpec::new(TrackRole::Strings, TrackTimbre::StringEnsemble),
            BackingTrackSpec::new(TrackRole::Pad, TrackTimbre::ChoirPad),
            BackingTrackSpec::new(TrackRole::Pluck, TrackTimbre::OrchestralHarp),
            BackingTrackSpec::new(TrackRole::Bass, TrackTimbre::AcousticBass),
        ],
        Style::LofiChill => vec![
            BackingTrackSpec::new(TrackRole::Keyboard, TrackTimbre::RhodesEp),
            BackingTrackSpec::new(TrackRole::Guitar, TrackTimbre::NylonGuitar),
            BackingTrackSpec::new(TrackRole::Pad, TrackTimbre::WarmPad),
            BackingTrackSpec::new(TrackRole::Pluck, TrackTimbre::Celesta),
            BackingTrackSpec::new(TrackRole::Drums, TrackTimbre::SoftBrushKit),
        ],
    }
}
