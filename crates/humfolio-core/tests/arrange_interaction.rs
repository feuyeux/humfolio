#![forbid(unsafe_code)]
#![expect(clippy::unwrap_used, reason = "tests unwrap fixed setup values")]

//! Interaction contracts: backing grooves respond to syncopated melody entrances,
//! play call-and-response inside real vocal breath windows, resolve cadences in the
//! post-vocal tail, and stay sensitive to the singer's rhythm rather than looping blindly.

use humfolio_core::arrange::{estimate_key_signature, generate_arrangement, ArrangeParams};
use humfolio_core::{
    Draft, KeyMode, KeySignature, Melody, Meter, ScoreNote, Style, TrackEvent, TrackRole,
};

fn note(id: &str, pitch: u8, onset: u64, dur: u64) -> ScoreNote {
    ScoreNote {
        event_id: id.to_string(),
        pitch,
        onset_tick: onset,
        duration_tick: dur,
        source_event_ids: vec![format!("raw_{id}")],
        source_frame_range: Some((onset * 25, (onset + dur) * 25)),
        spelling_override: None,
        confirmed_doubt: false,
        doubt_reasons: Vec::new(),
    }
}

fn melody_from(pairs: &[(u8, u64, u64)], bpm: u16) -> Melody {
    let notes: Vec<_> = pairs
        .iter()
        .enumerate()
        .map(|(i, &(p, on, d))| note(&format!("n{i}"), p, on, d))
        .collect();
    let draft = Draft {
        draft_id: format!("d_{bpm}"),
        project_id: "p_interact".into(),
        draft_rev: 1,
        base_melody_id: None,
        clip_id: "c_interact".into(),
        meter: Meter::FourFour,
        bpm,
        key_sig: KeySignature::C_MAJOR,
        pickup_ticks: 0,
        has_beat_grid: true,
        notes,
        manual_edit_ids: Vec::new(),
    };
    Melody::lock_from_draft(&draft, "m_interact".into(), 1, 1).unwrap()
}

/// Four bars with offbeat 16th/8th entrances, a 1-beat breath in bar 2 (2640..3120),
/// and a 2.5-beat tail after the last sung note (6480..7680).
fn expressive_melody() -> Melody {
    melody_from(
        &[
            (61, 0, 480),
            (64, 600, 240),
            (61, 840, 840),
            (59, 1680, 240),
            (57, 1920, 240),
            (59, 2160, 480),
            (59, 3120, 240),
            (62, 3360, 480),
            (61, 3840, 480),
            (64, 4320, 240),
            (66, 4560, 240),
            (68, 4800, 480),
            (66, 5280, 480),
            (61, 5760, 240),
            (64, 6000, 480),
        ],
        98,
    )
}

fn onsets_non_drum(arr: &humfolio_core::Arrangement) -> Vec<(TrackRole, u64, u64, u8)> {
    arr.tracks
        .iter()
        .filter(|t| t.role != TrackRole::Drums)
        .flat_map(|t| {
            t.events
                .iter()
                .map(|e| (t.role, e.onset_tick, e.duration_tick, e.pitch))
        })
        .collect()
}

#[test]
fn backing_answers_inside_real_breath_gaps_without_overlapping_voice() {
    let mel = expressive_melody();
    for style in Style::ALL {
        let arr = generate_arrangement(
            &mel,
            &ArrangeParams {
                arrangement_id: format!("a_{style:?}"),
                style,
                seed: 2,
                fixed_bars: vec![],
                target_bars: vec![],
                parent: None,
                created_at: 1,
            },
        )
        .unwrap();
        assert_eq!(arr.melody_id, mel.melody_id());

        let overlap_vocal = |on: u64, dur: u64| {
            mel.notes()
                .iter()
                .any(|n| n.onset_tick < on + dur && on < n.onset_tick + n.duration_tick)
        };

        // Non-drum backing notes whose entire span fits inside the bar-2 breath (2640..3120).
        let breath_notes = onsets_non_drum(&arr)
            .into_iter()
            .filter(|&(_, on, dur, _)| (2640..=3120 - dur).contains(&on) && !overlap_vocal(on, dur))
            .count();
        assert!(
            breath_notes >= 2,
            "style={style:?} should answer inside the bar-2 breath window, got {breath_notes}"
        );

        // Post-final-vocal tail responses (after last sung note ends at 6480).
        let tail_notes = onsets_non_drum(&arr)
            .into_iter()
            .filter(|&(_, on, _, _)| (6480..7680).contains(&on))
            .count();
        assert!(
            tail_notes >= 2,
            "style={style:?} should answer in the final vocal tail after 6480, got {tail_notes}"
        );
    }
}

#[test]
fn syncopated_melody_landings_drive_bass_and_drum_accents() {
    let mel = expressive_melody();
    for style in [Style::LightPop, Style::CityPop] {
        let arr = generate_arrangement(
            &mel,
            &ArrangeParams {
                arrangement_id: format!("a_{style:?}"),
                style,
                seed: 2,
                fixed_bars: vec![],
                target_bars: vec![],
                parent: None,
                created_at: 1,
            },
        )
        .unwrap();
        // Key syncopated long entrances: 840 (long C#), 2160 (long offbeat 8th).
        for landing in [840u64, 2160] {
            let locked = arr.tracks.iter().any(|t| {
                matches!(t.role, TrackRole::Bass | TrackRole::Drums)
                    && t.events.iter().any(|e| {
                        (t.role != TrackRole::Drums || e.pitch == 36)
                            && e.onset_tick.abs_diff(landing) <= 90
                    })
            });
            assert!(
                locked,
                "style={style:?} bass/drums should lock to syncopated melody landing at {landing}"
            );
        }
    }

    // Solo PianoBallad has no band: the piano itself must answer and shift with syncopation.
    let solo = generate_arrangement(
        &mel,
        &ArrangeParams {
            arrangement_id: "a_solo".into(),
            style: Style::PianoBallad,
            seed: 2,
            fixed_bars: vec![],
            target_bars: vec![],
            parent: None,
            created_at: 1,
        },
    )
    .unwrap();
    let piano = solo
        .tracks
        .iter()
        .find(|t| t.role == TrackRole::Piano)
        .unwrap();
    let answers = piano
        .events
        .iter()
        .filter(|e| (6480..7680).contains(&e.onset_tick))
        .count();
    assert!(
        answers >= 2,
        "solo piano should answer in the post-vocal tail"
    );
}

#[test]
fn backing_rhythm_changes_with_melody_rhythm_not_fixed_loop() {
    let on_beat = melody_from(
        &[
            (60, 0, 480),
            (62, 480, 480),
            (64, 960, 480),
            (65, 1440, 480),
            (67, 1920, 480),
            (69, 2400, 480),
            (67, 2880, 480),
            (64, 3360, 480),
            (62, 3840, 480),
            (64, 4320, 480),
            (65, 4800, 480),
            (67, 5280, 480),
            (64, 5760, 480),
            (62, 6240, 480),
            (60, 6720, 960),
        ],
        98,
    );
    let syncopated = melody_from(
        &[
            (60, 120, 240),
            (62, 600, 240),
            (64, 840, 840),
            (62, 1800, 120),
            (60, 1920, 120),
            (67, 2160, 480),
            (64, 3360, 120),
            (62, 3480, 240),
            (60, 3960, 120),
            (64, 4320, 120),
            (65, 4680, 240),
            (67, 5040, 120),
            (64, 5760, 120),
            (62, 6120, 240),
            (60, 6480, 480),
        ],
        98,
    );
    assert_eq!(on_beat.notes().len(), syncopated.notes().len());

    for style in [Style::LightPop, Style::PianoBallad, Style::AcousticGuitar] {
        let gen = |m: &Melody| {
            generate_arrangement(
                m,
                &ArrangeParams {
                    arrangement_id: format!("a_{style:?}"),
                    style,
                    seed: 2,
                    fixed_bars: vec![],
                    target_bars: vec![],
                    parent: None,
                    created_at: 1,
                },
            )
            .unwrap()
        };
        let a = gen(&on_beat);
        let b = gen(&syncopated);
        let mut roles_differ = 0;
        for ta in &a.tracks {
            let tb = b.tracks.iter().find(|t| t.role == ta.role).unwrap();
            let sig = |t: &TrackEvent| (t.onset_tick, t.duration_tick);
            let ea: Vec<_> = ta.events.iter().map(sig).collect();
            let eb: Vec<_> = tb.events.iter().map(sig).collect();
            if ea != eb {
                roles_differ += 1;
            }
        }
        let expected = if style == Style::PianoBallad { 1 } else { 2 };
        assert!(
            roles_differ >= expected,
            "style={style:?} backing rhythm must adapt when singer switches from on-beat to syncopated phrasing (only {roles_differ} roles changed)"
        );
    }
}

#[test]
fn minor_key_estimation_accepts_melodic_raised_seventh() {
    // Baritone contour with A# (raised 7th of C# minor) and B natural passing tones in C# minor.
    let pitches = [
        54u8, 51, 48, 52, 49, 49, 46, 44, 48, 46, 46, 47, 46, 44, 42, 44, 46, 49, 52, 54, 52,
    ];
    let onsets_durs = [
        (0, 120),
        (120, 120),
        (360, 240),
        (600, 240),
        (840, 840),
        (1680, 240),
        (2040, 120),
        (2160, 240),
        (2400, 120),
        (2640, 480),
        (3600, 120),
        (3720, 240),
        (4080, 120),
        (4320, 120),
        (4440, 120),
        (4560, 480),
        (5040, 360),
        (5520, 480),
        (6000, 240),
        (6240, 240),
        (6480, 480),
    ];
    let pairs: Vec<_> = pitches
        .iter()
        .zip(onsets_durs)
        .map(|(&p, (on, d))| (p, on, d))
        .collect();
    let mel = melody_from(&pairs, 98);
    let key = estimate_key_signature(&mel);
    assert_eq!(
        (key.tonic_pc, key.mode),
        (1, KeyMode::Minor),
        "expected C# minor, got {key:?}"
    );
}

#[test]
#[expect(
    clippy::cast_precision_loss,
    reason = "mean over small bounded chord counts"
)]
fn keyboard_voicings_keep_coherent_register_and_no_semitone_clusters() {
    let mel = expressive_melody();
    for style in Style::ALL {
        let arr = generate_arrangement(
            &mel,
            &ArrangeParams {
                arrangement_id: format!("a_{style:?}"),
                style,
                seed: 1,
                fixed_bars: vec![],
                target_bars: vec![],
                parent: None,
                created_at: 1,
            },
        )
        .unwrap();
        for tr in &arr.tracks {
            if !matches!(
                tr.role,
                TrackRole::Keyboard | TrackRole::Guitar | TrackRole::Pad
            ) {
                continue;
            }
            let mut attacks: Vec<Vec<u8>> = Vec::new();
            let mut last_on = u64::MAX;
            for e in &tr.events {
                if e.onset_tick != last_on {
                    attacks.push(Vec::new());
                    last_on = e.onset_tick;
                }
                attacks.last_mut().unwrap().push(e.pitch);
            }
            let multi: Vec<&Vec<u8>> = attacks.iter().filter(|a| a.len() >= 3).collect();
            if multi.is_empty() {
                continue;
            }
            let cluster_hits = multi
                .iter()
                .filter(|a| a.windows(2).any(|w| w[1].abs_diff(w[0]) == 1))
                .count();
            let mean_center: f32 = multi
                .iter()
                .map(|a| a.iter().map(|&p| f32::from(p)).sum::<f32>() / a.len() as f32)
                .sum::<f32>()
                / multi.len() as f32;
            assert!(
                cluster_hits * 4 <= multi.len(),
                "style={style:?} role={:?} too many internal semitone clusters ({cluster_hits}/{})",
                tr.role,
                multi.len()
            );
            assert!(
                (52.0..=74.0).contains(&mean_center),
                "style={style:?} role={:?} mean voicing center {mean_center:.1} outside idiomatic 52..=74",
                tr.role
            );
        }
    }
}
