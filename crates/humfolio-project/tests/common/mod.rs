//! Shared project fixtures with a valid ten-second mono PCM payload.
use humfolio_core::{
    Arrangement, ArrangementTrack, Draft, KeySignature, Meter, OriginKind, ScoreNote, SourceClip,
    Style, TrackEvent, TrackRole, SAMPLE_RATE,
};
use sha2::{Digest, Sha256};

pub fn sample_pcm() -> &'static [u8] {
    static PCM: [u8; 10 * 48_000 * 4] = [0; 10 * 48_000 * 4];
    &PCM
}

pub fn sample_clip(project_id: &str) -> SourceClip {
    SourceClip {
        clip_id: "c1".into(),
        project_id: project_id.into(),
        source_offset_frames: 12 * SAMPLE_RATE,
        frame_count: 10 * SAMPLE_RATE,
        sample_rate: SAMPLE_RATE,
        channels: 1,
        sha256: format!("{:x}", Sha256::digest(sample_pcm())),
        origin_kind: OriginKind::Imported,
        created_at: 100,
    }
}

pub fn sample_draft(project_id: &str, draft_id: &str, pitch: u8) -> Draft {
    Draft {
        draft_id: draft_id.into(),
        project_id: project_id.into(),
        draft_rev: 1,
        base_melody_id: None,
        clip_id: "c1".into(),
        meter: Meter::FourFour,
        bpm: 96,
        key_sig: KeySignature::C_MAJOR,
        pickup_ticks: 0,
        has_beat_grid: true,
        notes: vec![ScoreNote {
            event_id: "n1".into(),
            pitch,
            onset_tick: 0,
            duration_tick: 480,
            source_event_ids: vec!["r1".into()],
            source_frame_range: Some((0, 24_000)),
            spelling_override: None,
            confirmed_doubt: false,
            doubt_reasons: Vec::new(),
        }],
        manual_edit_ids: Vec::new(),
    }
}

pub fn sample_arrangement(project_id: &str, melody_id: &str) -> Arrangement {
    Arrangement {
        arrangement_id: "a1".into(),
        project_id: project_id.into(),
        melody_id: melody_id.into(),
        parent_arrangement_id: None,
        style: Style::LightPop,
        seed: 41,
        density: Default::default(),
        harmony_flavor: Default::default(),
        lead_timbre: Default::default(),
        template_version: "1.0".into(),
        chords: vec![],
        fixed_bars: vec![],
        tracks: vec![ArrangementTrack {
            track_id: "t_piano".into(),
            name: "Piano".into(),
            role: TrackRole::Piano,
            timbre: None,
            gain_db: 0.0,
            muted: false,
            events: vec![TrackEvent {
                bar_index: 1,
                pitch: 60,
                onset_tick: 0,
                duration_tick: 480,
                velocity: 80,
            }],
        }],
        favorited: false,
        created_at: 200,
    }
}
