#![forbid(unsafe_code)]

//! Localized labels and serialization codes for styles, lead/backing instruments,
//! track timbres, density, and harmony flavor in the Arrange UI.

use humfolio_core::{
    ArrangeDensity, ChordSlot, HarmonyFlavor, LeadTimbre, Locale, Style, TrackRole, TrackTimbre,
};

pub fn style_label(style: Style, locale: Locale) -> &'static str {
    let is_zh = locale == Locale::Zh;
    match (style, is_zh) {
        (Style::PianoBallad, true) => "钢琴抒情",
        (Style::PianoBallad, false) => "Piano Ballad",
        (Style::LightPop, true) => "轻流行",
        (Style::LightPop, false) => "Light Pop",
        (Style::AcousticGuitar, true) => "民谣吉他",
        (Style::AcousticGuitar, false) => "Acoustic Guitar",
        (Style::WarmStrings, true) => "弦乐抒情",
        (Style::WarmStrings, false) => "Warm Strings",
        (Style::CityPop, true) => "都市流行",
        (Style::CityPop, false) => "City Pop",
        (Style::JazzLounge, true) => "爵士小酒馆",
        (Style::JazzLounge, false) => "Jazz Lounge",
        (Style::Cinematic, true) => "史诗交响",
        (Style::Cinematic, false) => "Cinematic",
        (Style::LofiChill, true) => "氛围 Lo-Fi",
        (Style::LofiChill, false) => "Dreamy Lo-Fi",
    }
}

pub fn density_code(d: ArrangeDensity) -> &'static str {
    match d {
        ArrangeDensity::Sparse => "sparse",
        ArrangeDensity::Balanced => "balanced",
        ArrangeDensity::Full => "full",
    }
}

pub fn density_from_code(code: &str) -> ArrangeDensity {
    match code {
        "sparse" => ArrangeDensity::Sparse,
        "full" => ArrangeDensity::Full,
        _ => ArrangeDensity::Balanced,
    }
}

pub fn density_label(d: ArrangeDensity, locale: Locale) -> &'static str {
    let is_zh = locale == Locale::Zh;
    match (d, is_zh) {
        (ArrangeDensity::Sparse, true) => "稀疏",
        (ArrangeDensity::Sparse, false) => "Sparse",
        (ArrangeDensity::Balanced, true) => "标准",
        (ArrangeDensity::Balanced, false) => "Balanced",
        (ArrangeDensity::Full, true) => "饱满",
        (ArrangeDensity::Full, false) => "Full",
    }
}

pub fn harmony_code(h: HarmonyFlavor) -> &'static str {
    match h {
        HarmonyFlavor::Triads => "triads",
        HarmonyFlavor::PopColor => "pop_color",
        HarmonyFlavor::JazzRich => "jazz_rich",
    }
}

pub fn harmony_from_code(code: &str) -> HarmonyFlavor {
    match code {
        "triads" => HarmonyFlavor::Triads,
        "jazz_rich" => HarmonyFlavor::JazzRich,
        _ => HarmonyFlavor::PopColor,
    }
}

pub fn harmony_label(h: HarmonyFlavor, locale: Locale) -> &'static str {
    let is_zh = locale == Locale::Zh;
    match (h, is_zh) {
        (HarmonyFlavor::Triads, true) => "纯净三和弦",
        (HarmonyFlavor::Triads, false) => "Clean Triads",
        (HarmonyFlavor::PopColor, true) => "流行色彩",
        (HarmonyFlavor::PopColor, false) => "Pop Color",
        (HarmonyFlavor::JazzRich, true) => "爵士丰富",
        (HarmonyFlavor::JazzRich, false) => "Rich 7ths",
    }
}

pub fn lead_code(lt: LeadTimbre) -> &'static str {
    match lt {
        LeadTimbre::Piano => "piano",
        LeadTimbre::ElectricPiano => "electric_piano",
        LeadTimbre::AcousticGuitar => "acoustic_guitar",
        LeadTimbre::Strings => "strings",
        LeadTimbre::Violin => "violin",
        LeadTimbre::Flute => "flute",
        LeadTimbre::Saxophone => "saxophone",
        LeadTimbre::SynthLead => "synth_lead",
    }
}

pub fn lead_from_code(code: &str) -> LeadTimbre {
    match code {
        "electric_piano" => LeadTimbre::ElectricPiano,
        "acoustic_guitar" => LeadTimbre::AcousticGuitar,
        "strings" => LeadTimbre::Strings,
        "violin" => LeadTimbre::Violin,
        "flute" => LeadTimbre::Flute,
        "saxophone" => LeadTimbre::Saxophone,
        "synth_lead" => LeadTimbre::SynthLead,
        _ => LeadTimbre::Piano,
    }
}

pub fn lead_label(lt: LeadTimbre, locale: Locale) -> &'static str {
    let is_zh = locale == Locale::Zh;
    match (lt, is_zh) {
        (LeadTimbre::Piano, true) => "钢琴",
        (LeadTimbre::Piano, false) => "Piano",
        (LeadTimbre::ElectricPiano, true) => "电钢",
        (LeadTimbre::ElectricPiano, false) => "Electric Piano",
        (LeadTimbre::AcousticGuitar, true) => "原声吉他",
        (LeadTimbre::AcousticGuitar, false) => "Acoustic Guitar",
        (LeadTimbre::Strings, true) => "弦乐合奏",
        (LeadTimbre::Strings, false) => "Strings",
        (LeadTimbre::Violin, true) => "小提琴",
        (LeadTimbre::Violin, false) => "Violin",
        (LeadTimbre::Flute, true) => "长笛",
        (LeadTimbre::Flute, false) => "Flute",
        (LeadTimbre::Saxophone, true) => "萨克斯",
        (LeadTimbre::Saxophone, false) => "Saxophone",
        (LeadTimbre::SynthLead, true) => "合成主音",
        (LeadTimbre::SynthLead, false) => "Synth Lead",
    }
}

pub fn role_label(role: TrackRole, locale: Locale) -> &'static str {
    let is_zh = locale == Locale::Zh;
    match (role, is_zh) {
        (TrackRole::MelodyGuide, true) => "主旋律示范",
        (TrackRole::MelodyGuide, false) => "Melody Guide",
        (TrackRole::Piano, true) => "钢琴",
        (TrackRole::Piano, false) => "Piano",
        (TrackRole::Keyboard, true) => "电钢键盘",
        (TrackRole::Keyboard, false) => "Keyboard",
        (TrackRole::Guitar, true) => "吉他",
        (TrackRole::Guitar, false) => "Guitar",
        (TrackRole::Strings, true) => "弦乐",
        (TrackRole::Strings, false) => "Strings",
        (TrackRole::Pad, true) => "氛围铺底",
        (TrackRole::Pad, false) => "Synth Pad",
        (TrackRole::Pluck, true) => "竖琴点缀",
        (TrackRole::Pluck, false) => "Harp / Pluck",
        (TrackRole::Bass, true) => "贝斯",
        (TrackRole::Bass, false) => "Bass",
        (TrackRole::Drums, true) => "鼓组",
        (TrackRole::Drums, false) => "Drums",
    }
}

pub fn role_color(role: TrackRole) -> &'static str {
    match role {
        TrackRole::MelodyGuide => "#6d28d9",
        TrackRole::Piano => "#247265",
        TrackRole::Keyboard => "#0284c7",
        TrackRole::Guitar => "#b45309",
        TrackRole::Strings => "#7c3aed",
        TrackRole::Pad => "#0f766e",
        TrackRole::Pluck => "#d97706",
        TrackRole::Bass => "#1e3a8a",
        TrackRole::Drums => "#be123c",
    }
}

pub fn timbre_label(timbre: TrackTimbre, locale: Locale) -> &'static str {
    let is_zh = locale == Locale::Zh;
    match (timbre, is_zh) {
        (TrackTimbre::GrandPiano, true) => "三角大钢琴",
        (TrackTimbre::GrandPiano, false) => "Grand Piano",
        (TrackTimbre::BrightPiano, true) => "明亮钢琴",
        (TrackTimbre::BrightPiano, false) => "Bright Piano",
        (TrackTimbre::RhodesEp, true) => "Rhodes 电钢",
        (TrackTimbre::RhodesEp, false) => "Rhodes EP",
        (TrackTimbre::FmEp, true) => "水晶电钢",
        (TrackTimbre::FmEp, false) => "Crystal FM EP",
        (TrackTimbre::WarmOrgan, true) => "温暖风琴",
        (TrackTimbre::WarmOrgan, false) => "Warm Organ",
        (TrackTimbre::SteelGuitar, true) => "钢弦民谣",
        (TrackTimbre::SteelGuitar, false) => "Steel Acoustic",
        (TrackTimbre::NylonGuitar, true) => "尼龙古典",
        (TrackTimbre::NylonGuitar, false) => "Nylon Classical",
        (TrackTimbre::CleanElectric, true) => "清音电吉他",
        (TrackTimbre::CleanElectric, false) => "Clean Electric",
        (TrackTimbre::StringEnsemble, true) => "弦乐合奏",
        (TrackTimbre::StringEnsemble, false) => "String Ensemble",
        (TrackTimbre::SlowStrings, true) => "柔和慢弦",
        (TrackTimbre::SlowStrings, false) => "Slow Strings",
        (TrackTimbre::PizzicatoStrings, true) => "拨弦弦乐",
        (TrackTimbre::PizzicatoStrings, false) => "Pizzicato",
        (TrackTimbre::WarmPad, true) => "温暖铺底",
        (TrackTimbre::WarmPad, false) => "Warm Pad",
        (TrackTimbre::DreamPad, true) => "梦幻水晶",
        (TrackTimbre::DreamPad, false) => "Dream Pad",
        (TrackTimbre::ChoirPad, true) => "人声和声",
        (TrackTimbre::ChoirPad, false) => "Choir Pad",
        (TrackTimbre::OrchestralHarp, true) => "管弦竖琴",
        (TrackTimbre::OrchestralHarp, false) => "Orchestral Harp",
        (TrackTimbre::Celesta, true) => "钢片琴",
        (TrackTimbre::Celesta, false) => "Celesta",
        (TrackTimbre::Marimba, true) => "马林巴",
        (TrackTimbre::Marimba, false) => "Marimba",
        (TrackTimbre::FingerBass, true) => "指弹电贝斯",
        (TrackTimbre::FingerBass, false) => "Finger Bass",
        (TrackTimbre::AcousticBass, true) => "原声大贝斯",
        (TrackTimbre::AcousticBass, false) => "Upright Bass",
        (TrackTimbre::SynthBass, true) => "合成贝斯",
        (TrackTimbre::SynthBass, false) => "Synth Bass",
        (TrackTimbre::PopKit, true) => "流行套鼓",
        (TrackTimbre::PopKit, false) => "Pop Kit",
        (TrackTimbre::SoftBrushKit, true) => "轻柔爵士刷",
        (TrackTimbre::SoftBrushKit, false) => "Soft Brush",
        (TrackTimbre::ElectronicKit, true) => "电子律动",
        (TrackTimbre::ElectronicKit, false) => "Electronic Kit",
    }
}

pub fn format_chord_preview(chords: &[ChordSlot]) -> String {
    let shown: Vec<String> = chords
        .iter()
        .take(6)
        .map(|s| s.chord.display_name(false))
        .collect();
    if chords.len() > 6 {
        format!("{} …", shown.join(" → "))
    } else {
        shown.join(" → ")
    }
}
