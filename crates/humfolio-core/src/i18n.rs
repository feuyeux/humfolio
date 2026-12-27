#![forbid(unsafe_code)]

//! Offline 7-language localization catalog (`01 R13 / 02 D7 / 03 §2.2`).
//!
//! Global brand is unified as `Humfolio` across all 7 languages (`D1`).
//! Locale resolution priority: explicit user choice > OS language preference list > `En`.
//! Never infers locale from flags, IP, or nationality.

use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;

use crate::BRAND_NAME;

/// First-wave 7 supported locales (`01 §2.1 / 03 §2.2`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Locale {
    Zh,
    En,
    Es,
    Ja,
    Ko,
    Id,
    Th,
}

impl Locale {
    pub const ALL: [Locale; 7] = [
        Locale::Zh,
        Locale::En,
        Locale::Es,
        Locale::Ja,
        Locale::Ko,
        Locale::Id,
        Locale::Th,
    ];

    pub const fn code(self) -> &'static str {
        match self {
            Self::Zh => "zh",
            Self::En => "en",
            Self::Es => "es",
            Self::Ja => "ja",
            Self::Ko => "ko",
            Self::Id => "id",
            Self::Th => "th",
        }
    }

    pub const fn bcp47(self) -> &'static str {
        match self {
            Self::Zh => "zh-Hans",
            Self::En => "en",
            Self::Es => "es",
            Self::Ja => "ja",
            Self::Ko => "ko",
            Self::Id => "id",
            Self::Th => "th",
        }
    }

    /// Autonym displayed in the language switcher menu (no flags!).
    pub const fn autonym(self) -> &'static str {
        match self {
            Self::Zh => "简体中文",
            Self::En => "English",
            Self::Es => "Español",
            Self::Ja => "日本語",
            Self::Ko => "한국어",
            Self::Id => "Bahasa Indonesia",
            Self::Th => "ไทย",
        }
    }

    /// Parse a BCP-47 or short language tag (`"zh-CN"`, `"en-US"`, `"ja"`, `"id-ID"`, etc.).
    pub fn from_tag(tag: &str) -> Option<Self> {
        let primary = tag
            .trim()
            .split(['-', '_'])
            .next()?
            .to_ascii_lowercase();
        match primary.as_str() {
            "zh" => Some(Self::Zh),
            "en" => Some(Self::En),
            "es" => Some(Self::Es),
            "ja" => Some(Self::Ja),
            "ko" => Some(Self::Ko),
            "id" | "in" => Some(Self::Id),
            "th" => Some(Self::Th),
            _ => None,
        }
    }
}

/// Resolve active locale: explicit choice > OS preference list order > `Locale::En` (`01 R13 / 02 D7`).
pub fn resolve_locale<S: AsRef<str>>(explicit: Option<Locale>, os_preferences: &[S]) -> Locale {
    if let Some(chosen) = explicit {
        return chosen;
    }
    for pref in os_preferences {
        if let Some(loc) = Locale::from_tag(pref.as_ref()) {
            return loc;
        }
    }
    Locale::En
}

/// Safe grapheme-cluster truncation preventing broken Thai combining marks or CJK/emoji splits (`02 §7.5`).
pub fn truncate_graphemes(input: &str, max_graphemes: usize) -> String {
    let mut iter = input.graphemes(true);
    let mut out = String::new();
    for _ in 0..max_graphemes {
        match iter.next() {
            Some(g) => out.push_str(g),
            None => return out,
        }
    }
    if iter.next().is_some() {
        out.push('…');
    }
    out
}

/// Complete offline message catalog for one locale.
#[derive(Clone, Copy, Debug)]
pub struct MessageCatalog {
    pub locale: Locale,
    pub brand: &'static str,
    pub step_record: &'static str,
    pub step_edit: &'static str,
    pub step_arrange: &'static str,
    pub step_export: &'static str,
    pub local_privacy_notice: &'static str,
    pub start_recording: &'static str,
    pub import_audio: &'static str,
    pub generate_score: &'static str,
    pub lock_and_arrange: &'static str,
    pub no_voice_hint: &'static str,
    pub style_piano_ballad: &'static str,
    pub style_light_pop: &'static str,
    pub mode_follow_vocal: &'static str,
    pub mode_steady_tempo: &'static str,
    pub state_unsaved: &'static str,
    pub state_saving: &'static str,
    pub state_saved: &'static str,
    pub export_pure_backing: &'static str,
    pub export_vocal_mix: &'static str,
    pub export_print_pdf: &'static str,
    pub delete_confirm_note: &'static str,
    pub demo_title: &'static str,
}

impl MessageCatalog {
    pub const fn for_locale(locale: Locale) -> Self {
        match locale {
            Locale::Zh => Self {
                locale,
                brand: BRAND_NAME,
                step_record: "录入",
                step_edit: "校谱",
                step_arrange: "编曲",
                step_export: "导出",
                local_privacy_notice: "声音只在这台电脑上处理",
                start_recording: "开始录音",
                import_audio: "导入音频",
                generate_score: "生成乐谱",
                lock_and_arrange: "锁定旋律并编曲",
                no_voice_hint: "没听清连续的歌声，请选中有旋律的一段",
                style_piano_ballad: "钢琴抒情",
                style_light_pop: "轻流行",
                mode_follow_vocal: "跟随原唱",
                mode_steady_tempo: "按谱匀速",
                state_unsaved: "未保存",
                state_saving: "正在保存",
                state_saved: "已保存",
                export_pure_backing: "纯伴奏 WAV",
                export_vocal_mix: "原声混音 WAV",
                export_print_pdf: "打印五线谱 · PDF",
                delete_confirm_note: "仅删除项目内素材、草稿、版本与缓存，保留外部源文件与项目外导出文件。",
                demo_title: "微风来信",
            },
            Locale::En => Self {
                locale,
                brand: BRAND_NAME,
                step_record: "Record",
                step_edit: "Edit",
                step_arrange: "Arrange",
                step_export: "Export",
                local_privacy_notice: "Audio stays on this computer only.",
                start_recording: "Start Recording",
                import_audio: "Import Audio",
                generate_score: "Generate Score",
                lock_and_arrange: "Lock Melody & Arrange",
                no_voice_hint: "No steady singing detected. Select a segment with a clear melody.",
                style_piano_ballad: "Piano Ballad",
                style_light_pop: "Light Pop",
                mode_follow_vocal: "Follow Vocal",
                mode_steady_tempo: "Steady Tempo",
                state_unsaved: "Unsaved",
                state_saving: "Saving",
                state_saved: "Saved",
                export_pure_backing: "Backing Track WAV",
                export_vocal_mix: "Vocal Mix WAV",
                export_print_pdf: "Print Staff · PDF",
                delete_confirm_note: "Removes project clips, drafts, versions, and cache. Keeps external source and exported files.",
                demo_title: "A Little Breeze",
            },
            Locale::Es => Self {
                locale,
                brand: BRAND_NAME,
                step_record: "Grabar",
                step_edit: "Editar",
                step_arrange: "Arreglar",
                step_export: "Exportar",
                local_privacy_notice: "El audio se procesa solo en esta computadora.",
                start_recording: "Iniciar grabación",
                import_audio: "Importar audio",
                generate_score: "Generar partitura",
                lock_and_arrange: "Fijar melodía y arreglar",
                no_voice_hint: "No se detectó canto continuo. Selecciona un tramo con melodía clara.",
                style_piano_ballad: "Balada de piano",
                style_light_pop: "Pop ligero",
                mode_follow_vocal: "Seguir voz",
                mode_steady_tempo: "Tempo fijo",
                state_unsaved: "Sin guardar",
                state_saving: "Guardando",
                state_saved: "Guardado",
                export_pure_backing: "Acompañamiento WAV",
                export_vocal_mix: "Mezcla vocal WAV",
                export_print_pdf: "Imprimir pentagrama · PDF",
                delete_confirm_note: "Elimina clips, borradores, versiones y caché del proyecto. Conserva archivos externos.",
                demo_title: "Brisa suave",
            },
            Locale::Ja => Self {
                locale,
                brand: BRAND_NAME,
                step_record: "録音",
                step_edit: "編集",
                step_arrange: "編曲",
                step_export: "書き出し",
                local_privacy_notice: "音声はこのパソコン内だけで処理されます。",
                start_recording: "録音を開始",
                import_audio: "音声を読み込む",
                generate_score: "楽譜を作成",
                lock_and_arrange: "主旋律を確定して編曲",
                no_voice_hint: "連続した歌声が検出できませんでした。旋律のある区間を選んでください。",
                style_piano_ballad: "ピアノバラード",
                style_light_pop: "ライトポップ",
                mode_follow_vocal: "原唱に追従",
                mode_steady_tempo: "一定テンポ",
                state_unsaved: "未保存",
                state_saving: "保存中",
                state_saved: "保存済み",
                export_pure_backing: "伴奏のみ WAV",
                export_vocal_mix: "ボーカル入り WAV",
                export_print_pdf: "五線譜を印刷 · PDF",
                delete_confirm_note: "プロジェクト内の素材・下書き・版・キャッシュのみ削除し、外部の元ファイルと書き出しファイルは残します。",
                demo_title: "そよ風の便り",
            },
            Locale::Ko => Self {
                locale,
                brand: BRAND_NAME,
                step_record: "녹음",
                step_edit: "편집",
                step_arrange: "편곡",
                step_export: "내보내기",
                local_privacy_notice: "음성은 이 컴퓨터 안에서만 처리됩니다.",
                start_recording: "녹음 시작",
                import_audio: "오디오 가져오기",
                generate_score: "악보 만들기",
                lock_and_arrange: "멜로디 확정 및 편곡",
                no_voice_hint: "연속된 노랫소리가 감지되지 않았습니다. 멜로디가 있는 구간을 선택하세요.",
                style_piano_ballad: "피아노 발라드",
                style_light_pop: "라이트 팝",
                mode_follow_vocal: "원창 따라가기",
                mode_steady_tempo: "일정 템포",
                state_unsaved: "저장 안 됨",
                state_saving: "저장 중",
                state_saved: "저장됨",
                export_pure_backing: "반주 전용 WAV",
                export_vocal_mix: "보컬 믹스 WAV",
                export_print_pdf: "오선보 인쇄 · PDF",
                delete_confirm_note: "프로젝트 내부 클립, 초안, 버전, 캐시만 삭제하며 외부 원본 및 내보낸 파일은 유지합니다.",
                demo_title: "산들바람",
            },
            Locale::Id => Self {
                locale,
                brand: BRAND_NAME,
                step_record: "Rekam",
                step_edit: "Edit",
                step_arrange: "Aransemen",
                step_export: "Ekspor",
                local_privacy_notice: "Audio hanya diproses di komputer ini.",
                start_recording: "Mulai Merekam",
                import_audio: "Impor Audio",
                generate_score: "Buat Partitur",
                lock_and_arrange: "Kunci Melodi & Aransir",
                no_voice_hint: "Tidak ada nyanyian berkelanjutan terdeteksi. Pilih bagian dengan melodi jelas.",
                style_piano_ballad: "Balada Piano",
                style_light_pop: "Pop Ringan",
                mode_follow_vocal: "Ikuti Vokal",
                mode_steady_tempo: "Tempo Tetap",
                state_unsaved: "Belum disimpan",
                state_saving: "Menyimpan",
                state_saved: "Tersimpan",
                export_pure_backing: "Iringan Saja WAV",
                export_vocal_mix: "Campuran Vokal WAV",
                export_print_pdf: "Cetak Paranada · PDF",
                delete_confirm_note: "Hanya menghapus klip, draf, versi, dan cache proyek. File sumber dan ekspor eksternal tetap aman.",
                demo_title: "Angin Sepoi",
            },
            Locale::Th => Self {
                locale,
                brand: BRAND_NAME,
                step_record: "อัดเสียง",
                step_edit: "แก้ไข",
                step_arrange: "เรียบเรียง",
                step_export: "ส่งออก",
                local_privacy_notice: "เสียงจะประมวลผลบนคอมพิวเตอร์เครื่องนี้เท่านั้น",
                start_recording: "เริ่มอัดเสียง",
                import_audio: "นำเข้าเสียง",
                generate_score: "สร้างโน้ตเพลง",
                lock_and_arrange: "ล็อกทำนองและเรียบเรียง",
                no_voice_hint: "ไม่พบเสียงร้องที่ต่อเนื่อง กรุณาเลือกช่วงที่มีทำนองชัดเจน",
                style_piano_ballad: "เปียโนบัลลาด",
                style_light_pop: "ไลต์ป็อป",
                mode_follow_vocal: "ตามเสียงร้อง",
                mode_steady_tempo: "จังหวะคงที่",
                state_unsaved: "ยังไม่บันทึก",
                state_saving: "กำลังบันทึก",
                state_saved: "บันทึกแล้ว",
                export_pure_backing: "ดนตรีประกอบ WAV",
                export_vocal_mix: "ผสมเสียงร้อง WAV",
                export_print_pdf: "พิมพ์โน้ตห้าเส้น · PDF",
                delete_confirm_note: "ลบเฉพาะคลิป ร่าง เวอร์ชัน และแคชของโปรเจกต์ คงไฟล์ต้นฉบับและไฟล์ที่ส่งออกภายนอกไว้",
                demo_title: "สายลมเบา ๆ",
            },
        }
    }

    /// All mandatory string fields for automated non-empty i18n checks (`T-U01`).
    pub fn all_fields(&self) -> [(&'static str, &'static str); 22] {
        [
            ("brand", self.brand),
            ("step_record", self.step_record),
            ("step_edit", self.step_edit),
            ("step_arrange", self.step_arrange),
            ("step_export", self.step_export),
            ("local_privacy_notice", self.local_privacy_notice),
            ("start_recording", self.start_recording),
            ("import_audio", self.import_audio),
            ("generate_score", self.generate_score),
            ("lock_and_arrange", self.lock_and_arrange),
            ("no_voice_hint", self.no_voice_hint),
            ("style_piano_ballad", self.style_piano_ballad),
            ("style_light_pop", self.style_light_pop),
            ("mode_follow_vocal", self.mode_follow_vocal),
            ("mode_steady_tempo", self.mode_steady_tempo),
            ("state_unsaved", self.state_unsaved),
            ("state_saving", self.state_saving),
            ("state_saved", self.state_saved),
            ("export_pure_backing", self.export_pure_backing),
            ("export_vocal_mix", self.export_vocal_mix),
            ("export_print_pdf", self.export_print_pdf),
            ("delete_confirm_note", self.delete_confirm_note),
        ]
    }
}
