use humfolio_core::{arrange::*, quantize::*, *};
use humfolio_infer::*;
use humfolio_media::*;
use humfolio_synth::*;
fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("usage: inspect_arr <mono-48k.f32.pcm>")?;
    let bytes = std::fs::read(path)?;
    let (samples, tail) = bytes.as_chunks::<4>();
    if !tail.is_empty() {
        return Err("incomplete f32 sample".into());
    }
    let pcm: Vec<_> = samples.iter().copied().map(f32::from_le_bytes).collect();
    let frame_count = pcm.len() as u64;
    let clip = prepare_clip_selection(
        &DecodedAudio {
            channels: 1,
            sample_rate: SAMPLE_RATE,
            frame_count,
            interleaved: pcm,
        },
        "p",
        "c",
        0,
        frame_count,
        OriginKind::Recorded,
        0,
    )?;
    let out = LocalYinTranscriber.transcribe(&clip, &ModelConfig::default(), &false.into())?;
    let trim = clip.trimmed_leading_silence_frames;
    println!(
        "{} notes; trim {}ms; {:?}",
        out.raw_notes.len(),
        trim / 48,
        clip.quality
    );
    for (i, n) in out.raw_notes.iter().enumerate() {
        let samples = clip
            .clip_pcm_48k
            .get(usize::try_from(n.start_frame)?..usize::try_from(n.end_frame)?)
            .ok_or("note outside clip")?;
        let rms = (samples.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>()
            / f64::from(u32::try_from(samples.len())?))
        .sqrt();
        let prev = i.checked_sub(1).map_or(n, |k| &out.raw_notes[k]);
        let first = usize::try_from((n.start_frame.saturating_sub(trim) / 480).saturating_sub(2))?;
        let last = usize::try_from((n.end_frame.saturating_sub(trim) / 480).saturating_sub(2))?;
        let track = out
            .frame_f0_hz
            .get(first..last)
            .ok_or("note outside pitch track")?;
        let mut detail = String::new();
        for (j, &hz) in track.iter().enumerate().step_by(2) {
            if !hz.is_finite() || hz < 300. {
                continue;
            }
            let Some(w) = clip
                .analysis_mono_16k
                .get((first + j) * 160..)
                .filter(|w| w.len() >= 747)
            else {
                continue;
            };
            let diff = |k: usize| (0..640).map(|a| (w[a] - w[a + k]).powi(2)).sum::<f32>();
            let lag = 16000. / hz;
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "Checked finite pitches >= 300 Hz bound one or two periods to 0..=107 samples."
            )]
            let period = |multiple: f32| (lag * multiple).round() as usize;
            let power = w[..640].iter().map(|x| x * x).sum::<f32>() * 2.;
            if power == 0.0 {
                continue;
            }
            let a = diff(period(1.)) / power;
            let b = diff(period(2.)) / power;
            let odd = [0.5, 1.5, 2.5]
                .into_iter()
                .map(|m| {
                    let mut re = 0.;
                    let mut im = 0.;
                    for (idx, x) in (0u16..).zip(&w[..640]) {
                        let phi = std::f32::consts::TAU * f32::from(idx);
                        let y = x * (1. - (phi / 640.).cos());
                        re += y * (phi / lag * m).cos();
                        im += y * (phi / lag * m).sin();
                    }
                    (re * re + im * im) / power / 160.
                })
                .sum::<f32>();
            detail += &format!(" {:.0}/{:.0}/{:.1}", a * 1000., b * 1000., odd * 100.);
        }
        println!(
            "{:2} {:5} gap{:3} len{:4} p{:4.1} rms{:4.0} {:?} {}",
            i,
            n.start_frame / 48,
            n.start_frame.saturating_sub(prev.end_frame) / 48,
            (n.end_frame - n.start_frame) / 48,
            n.continuous_pitch,
            1000. * rms,
            n.doubt_reasons,
            detail
        );
    }
    let q = quantize_raw_notes(
        "p",
        "d",
        "c",
        &out.raw_notes,
        &QuantizeOptions {
            override_bpm: std::env::var("PROBE_BPM").ok().and_then(|v| v.parse().ok()),
            override_meter: Some(Meter::FourFour),
            allow_sixteenth_grid: true,
            ..Default::default()
        },
    )?;
    let mel = Melody::lock_from_draft(&q.draft, "m".into(), 1, 0)?;
    let arr = generate_arrangement(
        &mel,
        &ArrangeParams {
            style: Style::AcousticGuitar,
            seed: 2,
            arrangement_id: "a".into(),
            fixed_bars: vec![],
            target_bars: vec![],
            parent: None,
            created_at: 0,
        },
    )?;
    println!(
        "bpm {} key {:?} bars {} chords {:?}",
        mel.bpm(),
        estimate_key_signature(&mel),
        arr.chords.len(),
        arr.chords
            .iter()
            .map(|c| c.chord.display_name(false))
            .collect::<Vec<_>>()
    );
    for tr in &arr.tracks {
        let off = tr
            .events
            .iter()
            .filter(|e| {
                arr.chords
                    .iter()
                    .find(|slot| slot.bar_index == e.bar_index)
                    .is_some_and(|slot| !slot.chord.pitch_classes().contains(&(e.pitch % 12)))
            })
            .count();
        println!(
            "{:?} {} events, {} non-chord",
            tr.role,
            tr.events.len(),
            off
        );
    }
    for bus in [MixBusMode::GuideAudition, MixBusMode::PureBacking] {
        let render = render_arrangement_offline(
            &mel,
            &arr,
            PlaybackMode::SteadyTempo,
            bus,
            None,
            None,
            1,
            None,
            None,
        )?;
        println!("{bus:?} peak {} rms {}", render.peak_abs, render.rms_db);
    }

    let names = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    println!(
        "pickup {} bar_ticks {} melody notes:",
        mel.pickup_ticks(),
        mel.meter().bar_ticks()
    );
    let mut prev_end = mel.pickup_ticks();
    for n in mel.notes() {
        println!(
            "  {:4} {:3} gap{:4} dur{:4} {}",
            n.onset_tick,
            names[(n.pitch % 12) as usize],
            n.onset_tick.saturating_sub(prev_end),
            n.duration_tick,
            n.pitch
        );
        prev_end = n.onset_tick + n.duration_tick;
    }
    let styles = [Style::PianoBallad, Style::LightPop, Style::AcousticGuitar];
    for st in styles {
        let a = generate_arrangement(
            &mel,
            &ArrangeParams {
                style: st,
                seed: 2,
                arrangement_id: format!("{:?}", st),
                fixed_bars: vec![],
                target_bars: vec![],
                parent: None,
                created_at: 0,
            },
        )?;
        println!("=== {:?} key {:?} ===", st, estimate_key_signature(&mel));
        for c in &a.chords {
            println!(
                "slot bar {} on {} dur {} {}",
                c.bar_index,
                c.onset_tick,
                c.duration_tick,
                c.chord.display_name(false)
            );
        }
        for tr in &a.tracks {
            println!(
                "{:?} vel {}..{} gain {}",
                tr.role,
                tr.events.iter().map(|e| e.velocity).min().unwrap_or(0),
                tr.events.iter().map(|e| e.velocity).max().unwrap_or(0),
                tr.gain_db
            );
            for c in &a.chords {
                let evs: Vec<_> = tr
                    .events
                    .iter()
                    .filter(|e| {
                        e.onset_tick >= c.onset_tick
                            && e.onset_tick < c.onset_tick + c.duration_tick
                    })
                    .collect();
                let mut line = format!("  b{}+{}: ", c.bar_index, c.onset_tick);
                for e in evs {
                    line += &format!(
                        "{}+{}(v{}) ",
                        e.onset_tick - c.onset_tick,
                        e.pitch,
                        e.velocity
                    );
                }
                println!("{}", line);
            }
        }
    }

    let lead = render_melody_only_offline(
        &mel,
        PlaybackMode::SteadyTempo,
        None,
        LeadTimbre::Piano,
        None,
        None,
    )?;
    println!("lead peak {} rms {}", lead.peak_abs, lead.rms_db);
    Ok(())
}
