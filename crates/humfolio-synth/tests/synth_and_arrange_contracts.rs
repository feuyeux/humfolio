#![forbid(unsafe_code)]

//! WP-07 & WP-09 DoD contract tests:
//! - `T-S01`: Local re-arrangement (fixed bar 4, target bar 5), frozen exterior events, deterministic seed
//! - `T-S02`: Pure-backing bus guard rejects MelodyGuide / raw vocal & AUDIO_ALL_MUTED
//! - `T-P01` (callback budget segment): lock-free SPSC callback P99 < 25% of 5.33 ms block with 0 underruns + A/B clock mutual exclusion

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_lossless,
    clippy::unwrap_used,
    reason = "Synthesis test fixtures use bounded non-negative sample counts and unwrap verified local fixtures."
)]

use std::thread;

use humfolio_audio::{
    create_capture_ring, create_playback_ring, render_preroll_click_48k, AuditionSource,
    TransportClock, TransportState,
};
use humfolio_core::arrange::{generate_arrangement, ArrangeParams};
use humfolio_core::quantize::{covers_follow_vocal, fit_vocal_anchors};
use humfolio_core::{
    ArrangementTrack, BeatAnchor, BeatMap, Draft, ErrorCode, KeySignature, Melody, Meter,
    PlaybackMode, ScoreNote, Style, TrackEvent, TrackRole, SAMPLE_RATE,
};
use humfolio_synth::{render_arrangement_offline, MixBusMode};

fn sample_8bar_melody() -> Melody {
    // 8 bars in 4/4 (1920 ticks/bar), simple memorable C-major phrase
    let pitches = [
        60, 62, 64, 67, 69, 67, 64, 62, 60, 64, 67, 72, 71, 69, 67, 60,
    ];
    let notes: Vec<ScoreNote> = pitches
        .iter()
        .enumerate()
        .map(|(i, &p)| ScoreNote {
            event_id: format!("n{}", i + 1),
            pitch: p,
            onset_tick: (i as u64) * 960,
            duration_tick: 960,
            source_event_ids: vec![format!("r{}", i + 1)],
            source_frame_range: None,
            spelling_override: None,
            confirmed_doubt: false,
            doubt_reasons: Vec::new(),
        })
        .collect();
    let draft = Draft {
        draft_id: "d1".into(),
        project_id: "p1".into(),
        draft_rev: 1,
        base_melody_id: None,
        clip_id: "c1".into(),
        meter: Meter::FourFour,
        bpm: 96,
        key_sig: KeySignature::C_MAJOR,
        pickup_ticks: 0,
        has_beat_grid: true,
        notes,
        manual_edit_ids: Vec::new(),
    };
    Melody::lock_from_draft(&draft, "m3".into(), 1, 1000).unwrap()
}

/// T-S01: Local re-arrangement (`fixedBars=[4], targetBars=[5], seed=41`) is 100% deterministic
/// and leaves bar 4 chord and ALL events outside bar 5 verbatim unchanged (`01 R08 / 02 §7.4`).
#[test]
fn t_s01_local_rearrangement_determinism_and_exterior_freeze() {
    let mel = sample_8bar_melody();
    let parent = generate_arrangement(
        &mel,
        &ArrangeParams {
            arrangement_id: "a2".into(),
            style: Style::LightPop,
            seed: 10,
            fixed_bars: vec![],
            target_bars: vec![],
            parent: None,
            created_at: 100,
        },
    )
    .unwrap();
    assert_eq!(parent.chords.len(), 8);
    assert_eq!(parent.tracks.len(), 3); // Keyboard, Bass, Drums

    let params = ArrangeParams {
        arrangement_id: "a3".into(),
        style: Style::LightPop,
        seed: 41,
        fixed_bars: vec![4],
        target_bars: vec![5],
        parent: Some(&parent),
        created_at: 200,
    };
    let a3_run1 = generate_arrangement(&mel, &params).unwrap();
    let a3_run2 = generate_arrangement(&mel, &params).unwrap();

    // Exact byte/event determinism for identical `(Melody, params, template_version, seed)`
    assert_eq!(a3_run1, a3_run2);

    // Fixed bar 4 chord unchanged and marked fixed
    assert_eq!(a3_run1.chords[3].chord, parent.chords[3].chord);
    assert!(a3_run1.chords[3].fixed);

    // Every track event outside bar 5 is verbatim identical to parent `a2`!
    for (tr_new, tr_old) in a3_run1.tracks.iter().zip(parent.tracks.iter()) {
        let ext_new: Vec<_> = tr_new.events.iter().filter(|e| e.bar_index != 5).collect();
        let ext_old: Vec<_> = tr_old.events.iter().filter(|e| e.bar_index != 5).collect();
        assert_eq!(
            ext_new, ext_old,
            "track '{}' mutated events outside target bar 5!",
            tr_new.name
        );
    }

    // Also verify 3/4 style generates distinct patterns and zero drum fill overflow past bar end
    let mut d34 = Draft {
        draft_id: "d34".into(),
        project_id: "p1".into(),
        draft_rev: 1,
        base_melody_id: None,
        clip_id: "c1".into(),
        meter: Meter::ThreeFour,
        bpm: 100,
        key_sig: KeySignature::C_MAJOR,
        pickup_ticks: 0,
        has_beat_grid: true,
        notes: mel.notes()[..6].to_vec(),
        manual_edit_ids: Vec::new(),
    };
    for (i, n) in d34.notes.iter_mut().enumerate() {
        n.onset_tick = (i as u64) * 480;
        n.duration_tick = 480;
    }
    let mel34 = Melody::lock_from_draft(&d34, "m34".into(), 1, 100).unwrap();
    let arr34 = generate_arrangement(
        &mel34,
        &ArrangeParams {
            arrangement_id: "a34".into(),
            style: Style::LightPop,
            seed: 5,
            fixed_bars: vec![],
            target_bars: vec![],
            parent: None,
            created_at: 100,
        },
    )
    .unwrap();
    let drums34 = arr34
        .tracks
        .iter()
        .find(|t| t.role == TrackRole::Drums)
        .unwrap();
    for ev in &drums34.events {
        let bar_end = (ev.bar_index as u64) * Meter::ThreeFour.bar_ticks();
        assert!(ev.onset_tick + ev.duration_tick <= bar_end);
    }
}

/// T-S02: Pure-backing bus guard intercepts raw vocal / MelodyGuide injection (`EXPORT_FAILED`)
/// and blocks all-muted backing tracks (`AUDIO_ALL_MUTED`) (`I-05`).
#[test]
fn t_s02_pure_backing_bus_isolation_and_all_muted_guard() {
    let mel = sample_8bar_melody();
    let mut arr = generate_arrangement(
        &mel,
        &ArrangeParams {
            arrangement_id: "a1".into(),
            style: Style::LightPop,
            seed: 1,
            fixed_bars: vec![],
            target_bars: vec![],
            parent: None,
            created_at: 100,
        },
    )
    .unwrap();

    // 1. Clean pure backing succeeds (48 kHz stereo, non-silent, no clipping > 0.98)
    let clean = render_arrangement_offline(
        &mel,
        &arr,
        PlaybackMode::SteadyTempo,
        MixBusMode::PureBacking,
        None,
        None,
        1,
        None,
        None,
    )
    .unwrap();
    assert_eq!(clean.sample_rate, SAMPLE_RATE);
    assert_eq!(clean.channels, 2);
    assert!(clean.peak_abs > 0.01 && clean.peak_abs <= 0.99);

    // 2. Injecting raw vocal into PureBacking MUST fail with EXPORT_FAILED (`I-05`)
    let fake_vocal = vec![0.1f32; 48_000];
    let err_vocal = render_arrangement_offline(
        &mel,
        &arr,
        PlaybackMode::SteadyTempo,
        MixBusMode::PureBacking,
        None,
        Some(&fake_vocal),
        1,
        None,
        None,
    )
    .unwrap_err();
    assert_eq!(err_vocal.code, ErrorCode::ExportFailed);

    // 3. Injecting MelodyGuide track into PureBacking MUST fail with EXPORT_FAILED (`I-05`)
    let mut arr_with_guide = arr.clone();
    arr_with_guide.tracks.push(ArrangementTrack {
        track_id: "bad_guide".into(),
        name: "Injected Guide".into(),
        role: TrackRole::MelodyGuide,
        timbre: None,
        gain_db: 0.0,
        muted: false,
        events: vec![TrackEvent {
            bar_index: 1,
            pitch: 60,
            onset_tick: 0,
            duration_tick: 480,
            velocity: 90,
        }],
    });
    let err_guide = render_arrangement_offline(
        &mel,
        &arr_with_guide,
        PlaybackMode::SteadyTempo,
        MixBusMode::PureBacking,
        None,
        None,
        1,
        None,
        None,
    )
    .unwrap_err();
    assert_eq!(err_guide.code, ErrorCode::ExportFailed);

    // 4. All backing tracks muted -> AUDIO_ALL_MUTED (`I-05`)
    for tr in &mut arr.tracks {
        tr.muted = true;
    }
    let err_muted = render_arrangement_offline(
        &mel,
        &arr,
        PlaybackMode::SteadyTempo,
        MixBusMode::PureBacking,
        None,
        None,
        1,
        None,
        None,
    )
    .unwrap_err();
    assert_eq!(err_muted.code, ErrorCode::AudioAllMuted);

    // 5. VocalMix with unreliable BeatMap -> INVALID_BEAT_MAP (`I-04`)
    for tr in &mut arr.tracks {
        tr.muted = false;
    }
    let bad_bm = BeatMap::new(
        "bm_bad".into(),
        "p1".into(),
        mel.melody_id().into(),
        vec![
            BeatAnchor { tick: 0, frame: 0 },
            BeatAnchor {
                tick: 1920,
                frame: 120_000,
            },
        ],
        Some(150.0), // > 100 ms -> Unreliable
        1,
    )
    .unwrap();
    let err_mix = render_arrangement_offline(
        &mel,
        &arr,
        PlaybackMode::FollowVocal,
        MixBusMode::VocalMix,
        Some(&bad_bm),
        Some(&fake_vocal),
        1,
        None,
        None,
    )
    .unwrap_err();
    assert_eq!(err_mix.code, ErrorCode::InvalidBeatMap);
}

#[test]
fn vocal_alignment_validates_independent_onsets_and_covers_the_instrumental_tail() {
    let melody = sample_8bar_melody();
    let mut notes = melody.notes()[..5].to_vec();
    for (i, note) in notes.iter_mut().enumerate() {
        let frame = 19_200 + i as u64 * 60_000;
        note.source_frame_range = Some((frame, frame + 58_000));
    }
    let fit = |ns: &[ScoreNote]| fit_vocal_anchors(ns, Meter::FourFour, 0, 96);
    let (anchors, residual) = fit(&notes);
    assert_eq!(residual, Some(0.0));
    assert_eq!(anchors[0].frame, 19_200);
    assert_eq!(
        anchors[3],
        BeatAnchor {
            tick: 4800,
            frame: 317_200
        }
    );
    assert_eq!(
        anchors[4],
        BeatAnchor {
            tick: 5760,
            frame: 377_200
        }
    );
    assert!(fit(&notes[..2]).1.is_none());
    notes[1].source_frame_range = Some((91_200, 137_200));
    let (same_fit, drift) = fit(&notes);
    assert_eq!(anchors, same_fit);
    assert_eq!(drift, Some(250.0));
    notes[1].source_frame_range = Some((1, 137_200));
    assert!(fit(&notes).1.is_none());
}

#[test]
fn follow_vocal_rejects_uncovered_endpoints_before_rendering() {
    let melody = sample_8bar_melody();
    let mut arr = generate_arrangement(
        &melody,
        &ArrangeParams {
            arrangement_id: "coverage".into(),
            style: Style::LightPop,
            seed: 41,
            fixed_bars: vec![],
            target_bars: vec![],
            parent: None,
            created_at: 1,
        },
    )
    .unwrap();
    // A delayed vocal onset followed by absolute steady time would put
    // the next event in the past. Reject this for every synchronized bus.
    let map = |end_tick| {
        BeatMap::new(
            "alignment".into(),
            "p1".into(),
            melody.melody_id().into(),
            vec![
                BeatAnchor {
                    tick: 0,
                    frame: 19_200,
                },
                BeatAnchor {
                    tick: end_tick,
                    frame: end_tick * 62 + 24_000,
                },
            ],
            Some(12.0),
            1,
        )
        .unwrap()
    };
    let partial = map(1920);
    for bus in [
        MixBusMode::PureBacking,
        MixBusMode::VocalMix,
        MixBusMode::GuideAudition,
    ] {
        for incomplete in [None, Some(&partial)] {
            let error = render_arrangement_offline(
                &melody,
                &arr,
                PlaybackMode::FollowVocal,
                bus,
                incomplete,
                None,
                1,
                None,
                None,
            )
            .unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidBeatMap);
        }
    }
    let full = map(melody.end_tick());
    assert!(covers_follow_vocal(&full, &melody, Some(&arr)));
    arr.tracks[0].events.push(TrackEvent {
        bar_index: 9,
        onset_tick: melody.end_tick(),
        duration_tick: 120,
        pitch: 60,
        velocity: 82,
    });
    assert!(!covers_follow_vocal(&full, &melody, Some(&arr)));
    arr.tracks[0].muted = true;
    assert!(covers_follow_vocal(&full, &melody, Some(&arr)));
}

/// T-P01 (automated callback & SPSC budget segment): 48 kHz / 256-frame callback P99 < 1.33 ms, 0 underruns,
/// capture ring zero drop, pre-roll click isolation, and Normal vs A/B transport mutual exclusion.
#[test]
fn t_p01_realtime_spsc_callback_budget_and_transport_clock() {
    let block_frames = 256usize;
    let block_samples = block_frames * 2; // stereo
    let (mut prod, mut rt_play) = create_playback_ring(block_samples * 64);
    let (mut rt_cap, mut cap_cons) = create_capture_ring(block_samples * 64);

    // Pre-fill playback ring before starting callbacks
    let chunk = vec![0.25f32; block_samples];
    for _ in 0..32 {
        assert_eq!(prod.push_samples(&chunk), block_samples);
    }

    // Each batch begins with 32 queued blocks and room for 32 more. Let both
    // threads run concurrently, then rendezvous outside the timed callbacks.
    // An unpaced reader can otherwise outrun the producer and leave it spinning
    // on a full ring after the final read, blocking join forever.
    let (done, ready) = std::sync::mpsc::sync_channel(0);
    let bg = thread::spawn(move || {
        for _ in 0..125 {
            for _ in 0..32 {
                assert_eq!(prod.push_samples(&chunk), block_samples);
            }
            done.send(()).unwrap();
        }
        prod
    });

    let mut out_block = vec![0.0f32; block_samples];
    let mut cap_in = vec![0.1f32; block_samples];
    let mut cap_sink = Vec::new();
    let mut durations_ns = Vec::with_capacity(4000);

    for _ in 0..125 {
        for _ in 0..32 {
            durations_ns.push(rt_play.process_block(&mut out_block));
            rt_cap.push_captured_block(&cap_in);
            cap_in[0] = -cap_in[0];
            cap_cons.drain_into(&mut cap_sink);
        }
        ready
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
    }
    let prod = bg.join().unwrap();

    durations_ns.sort_unstable();
    let p99_us = durations_ns[(durations_ns.len() * 99) / 100] as f64 / 1000.0;
    let metrics = prod.telemetry().snapshot(block_frames, SAMPLE_RATE);
    assert_eq!(metrics.playback_underruns, 0);
    assert_eq!(
        cap_cons
            .telemetry()
            .snapshot(block_frames, SAMPLE_RATE)
            .capture_dropped_frames,
        0
    );
    // Hard budget: 25% of 5.33 ms = 1333.3 us (`02 §5.2`)
    assert!(
        p99_us < metrics.block_budget_us,
        "RT callback P99 {p99_us:.2}us exceeded 25% budget {:.2}us",
        metrics.block_budget_us
    );

    // Pre-roll click length check (4 beats @ 120 BPM = 2.0 s = 96,000 frames)
    let preroll = render_preroll_click_48k(120, 4);
    assert_eq!(preroll.len(), 96_000);

    // Transport mutual exclusion: Normal <-> A/B compare, source switch preserves beat
    let mut clock = TransportClock::default();
    clock.seek(2400);
    clock.start_normal(AuditionSource::VocalRaw, None);
    clock.switch_source(AuditionSource::PianoGuide);
    assert_eq!(
        clock.state(),
        &TransportState::NormalPlaying {
            source: AuditionSource::PianoGuide,
            tick: 2400,
            loop_range: None,
        }
    );
    clock.start_ab_compare("n6".into(), 2400, 480, 15_360);
    assert_eq!(
        clock.state(),
        &TransportState::AbComparing {
            target_event_id: "n6".into(),
            window_start_tick: 1920,
            window_end_tick: 3360,
            phase: 1,
            gap_ms: 220,
        }
    );
    clock.advance_ab_to_piano();
    assert!(matches!(
        clock.state(),
        TransportState::AbComparing { phase: 2, .. }
    ));
}

/// Verify all 8 backing roles, all 23 TrackTimbres, and all 8 LeadTimbres render cleanly without silence or NaN.
#[test]
fn all_backing_roles_timbres_and_lead_voices_render_cleanly() {
    use humfolio_core::arrange::{generate_arrangement_with_options, ArrangeOptions};
    use humfolio_core::{BackingTrackSpec, HarmonyFlavor, LeadTimbre, TrackTimbre};
    use humfolio_synth::{render_arrangement_offline_with_lead, render_melody_only_offline};

    let mel = sample_8bar_melody();
    for lt in LeadTimbre::ALL {
        let out = render_melody_only_offline(&mel, PlaybackMode::SteadyTempo, None, lt, None, None)
            .unwrap();
        assert!(out.peak_abs > 0.01 && out.peak_abs <= 0.99);
        assert!(out.stereo_interleaved.iter().all(|s| s.is_finite()));
    }

    for role in TrackRole::ALL_BACKING {
        for &timbre in TrackTimbre::options_for_role(role) {
            let arr = generate_arrangement_with_options(
                &mel,
                &ArrangeParams {
                    arrangement_id: format!("a_{}", timbre.code()),
                    style: Style::LightPop,
                    seed: 17,
                    fixed_bars: vec![],
                    target_bars: vec![],
                    parent: None,
                    created_at: 1,
                },
                &ArrangeOptions {
                    density: humfolio_core::ArrangeDensity::Balanced,
                    harmony_flavor: HarmonyFlavor::PopColor,
                    instrumentation: Some(vec![BackingTrackSpec::new(role, timbre)]),
                },
            )
            .unwrap();
            assert_eq!(arr.tracks.len(), 1);
            assert!(
                !arr.tracks[0].events.is_empty(),
                "{timbre:?} produced empty track"
            );
            let rendered = render_arrangement_offline_with_lead(
                &mel,
                &arr,
                PlaybackMode::SteadyTempo,
                MixBusMode::PureBacking,
                None,
                None,
                1,
                None,
                None,
                LeadTimbre::Piano,
            )
            .unwrap();
            assert!(
                rendered.peak_abs > 0.005 && rendered.peak_abs <= 0.99,
                "{timbre:?} had unexpected peak {}",
                rendered.peak_abs
            );
            assert!(rendered.stereo_interleaved.iter().all(|s| s.is_finite()));
        }
    }
}

#[test]
fn stem_cache_reuses_only_compatible_pcm_and_revalidates_bus() {
    use humfolio_core::LeadTimbre;
    use humfolio_synth::StemCache;
    use std::sync::{atomic::AtomicBool, Arc};
    let mel = sample_8bar_melody();
    let mut arr = generate_arrangement(
        &mel,
        &ArrangeParams {
            arrangement_id: "cached".into(),
            style: Style::LightPop,
            seed: 17,
            fixed_bars: vec![],
            target_bars: vec![],
            parent: None,
            created_at: 0,
        },
    )
    .unwrap();
    arr.tracks.truncate(1);
    let cache = StemCache::default();
    let render = |c: &StemCache, a: &humfolio_core::Arrangement, bpm| {
        c.render_mix(
            &mel,
            a,
            PlaybackMode::SteadyTempo,
            MixBusMode::PureBacking,
            None,
            None,
            1,
            None,
            bpm,
            LeadTimbre::Piano,
        )
    };
    let first = render(&cache, &arr, None).unwrap().render_interleaved();
    arr.tracks[0].gain_db -= 6.;
    let adjusted = render(&cache, &arr, None).unwrap().render_interleaved();
    assert_ne!(first, adjusted);
    assert_eq!(cache.hit_count(), 1);
    let exported = cache
        .render_offline(
            &mel,
            &arr,
            PlaybackMode::SteadyTempo,
            MixBusMode::PureBacking,
            None,
            None,
            1,
            None,
            None,
            LeadTimbre::Piano,
        )
        .unwrap();
    assert_eq!(adjusted, exported.stereo_interleaved);
    assert_eq!(cache.hit_count(), 2);
    arr.tracks[0].events[0].pitch += 1;
    assert_ne!(
        render(&cache, &arr, None).unwrap().render_interleaved(),
        adjusted
    );
    assert_ne!(
        render(&cache, &arr, Some(114)).unwrap().frames(),
        adjusted.len() / 2
    );
    assert_eq!(cache.hit_count(), 2);
    arr.tracks[0].muted = true;
    assert_eq!(
        render(&cache, &arr, None).unwrap_err().code,
        ErrorCode::AudioAllMuted
    );
    arr.tracks[0].muted = false;
    let cancelled = cache.with_cancel_token(Arc::new(AtomicBool::new(true)));
    assert_eq!(
        render(&cancelled, &arr, None).unwrap_err().code,
        ErrorCode::InvalidTransition
    );
    cache.clear();
    render(&cache, &arr, None).unwrap();
    assert_eq!(cache.hit_count(), 0);
}

#[test]
fn all_eight_styles_render_distinct_with_expected_bands_and_density_ordering() {
    use humfolio_core::arrange::{generate_arrangement_with_options, ArrangeOptions};
    use humfolio_core::{default_instrumentation_for_style, ArrangeDensity, HarmonyFlavor};

    let mel = sample_8bar_melody();
    let total_events =
        |a: &humfolio_core::Arrangement| -> usize { a.tracks.iter().map(|t| t.events.len()).sum() };

    let mut signatures = Vec::new();
    for st in Style::ALL {
        let expected_roles: Vec<TrackRole> = default_instrumentation_for_style(st)
            .into_iter()
            .map(|s| s.role)
            .collect();
        let make = |density, seed| {
            generate_arrangement_with_options(
                &mel,
                &ArrangeParams {
                    arrangement_id: format!("st_{st:?}_{density:?}"),
                    style: st,
                    seed,
                    fixed_bars: vec![],
                    target_bars: vec![],
                    parent: None,
                    created_at: 100,
                },
                &ArrangeOptions {
                    density,
                    harmony_flavor: HarmonyFlavor::JazzRich,
                    instrumentation: None,
                },
            )
            .unwrap()
        };

        let sparse = make(ArrangeDensity::Sparse, 21);
        let balanced = make(ArrangeDensity::Balanced, 21);
        let full = make(ArrangeDensity::Full, 21);

        let got_roles: Vec<TrackRole> = balanced.tracks.iter().map(|t| t.role).collect();
        assert_eq!(got_roles, expected_roles, "unexpected band for {st:?}");
        assert!(
            total_events(&sparse) < total_events(&full),
            "{st:?}: expected sparse ({}) < full ({})",
            total_events(&sparse),
            total_events(&full)
        );

        let audio = render_arrangement_offline(
            &mel,
            &full,
            PlaybackMode::SteadyTempo,
            MixBusMode::PureBacking,
            None,
            None,
            1,
            None,
            None,
        )
        .unwrap();
        assert!(
            audio.peak_abs > 0.01 && audio.peak_abs <= 0.99,
            "{st:?}: unexpected peak {}",
            audio.peak_abs
        );
        assert!(audio.stereo_interleaved.iter().all(|s| s.is_finite()));

        if st == Style::JazzLounge {
            let bass = balanced
                .tracks
                .iter()
                .find(|t| t.role == TrackRole::Bass)
                .unwrap();
            let unique_pitches: std::collections::BTreeSet<u8> = bass
                .events
                .iter()
                .filter(|e| e.bar_index <= 4)
                .map(|e| e.pitch)
                .collect();
            assert!(
                unique_pitches.len() >= 3,
                "JazzLounge bass should walk >= 3 distinct pitches, got {unique_pitches:?}"
            );
        }
        if st == Style::CityPop {
            let drums = full
                .tracks
                .iter()
                .find(|t| t.role == TrackRole::Drums)
                .unwrap();
            assert!(
                drums
                    .events
                    .iter()
                    .any(|e| matches!(e.pitch, 45 | 49 | 50 | 54)),
                "CityPop drums should include expanded kit pieces"
            );
            // Verify T-S01 local freeze determinism on CityPop
            let local = ArrangeParams {
                arrangement_id: "city_local".into(),
                style: Style::CityPop,
                seed: 99,
                fixed_bars: vec![3],
                target_bars: vec![4],
                parent: Some(&full),
                created_at: 200,
            };
            let r1 = generate_arrangement(&mel, &local).unwrap();
            let r2 = generate_arrangement(&mel, &local).unwrap();
            assert_eq!(r1, r2);
            for (tn, to) in r1.tracks.iter().zip(full.tracks.iter()) {
                let ext_n: Vec<_> = tn.events.iter().filter(|e| e.bar_index != 4).collect();
                let ext_o: Vec<_> = to.events.iter().filter(|e| e.bar_index != 4).collect();
                assert_eq!(ext_n, ext_o, "CityPop local freeze mutated exterior bar");
            }
        }
        if st == Style::Cinematic {
            let harp = balanced
                .tracks
                .iter()
                .find(|t| t.role == TrackRole::Pluck)
                .unwrap();
            let bar1_count = harp.events.iter().filter(|e| e.bar_index == 1).count();
            assert!(
                bar1_count >= 6,
                "Cinematic harp should sweep >= 6 notes on phrase start, got {bar1_count}"
            );
        }

        type TrackSig = (TrackRole, usize, Vec<(u32, u8, u64)>);
        let sig: Vec<TrackSig> = balanced
            .tracks
            .iter()
            .map(|t| {
                (
                    t.role,
                    t.events.len(),
                    t.events
                        .iter()
                        .take(8)
                        .map(|e| (e.bar_index, e.pitch, e.onset_tick))
                        .collect(),
                )
            })
            .collect();
        signatures.push((st, sig));
    }

    for i in 0..signatures.len() {
        for j in (i + 1)..signatures.len() {
            assert_ne!(
                signatures[i].1, signatures[j].1,
                "{:?} and {:?} generated identical signatures",
                signatures[i].0, signatures[j].0
            );
        }
    }
}
