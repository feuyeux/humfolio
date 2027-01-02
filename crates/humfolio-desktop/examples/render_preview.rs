#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "Preview frame counts and RMS dB values fit cleanly in f32/f64."
)]

use std::path::PathBuf;

use humfolio_core::arrange::{estimate_key_signature, generate_arrangement, ArrangeParams};
use humfolio_core::quantize::{
    build_beat_map_from_quantize, covers_follow_vocal, quantize_raw_notes, QuantizeOptions,
};
use humfolio_core::{Melody, Meter, OriginKind, PlaybackMode, Style, TrackRole, SAMPLE_RATE};
use humfolio_infer::{LocalYinTranscriber, ModelConfig, Transcriber};
use humfolio_media::{prepare_clip_selection, DecodedAudio};
use humfolio_score::encode_wav_24bit_stereo;
use humfolio_synth::{
    render_arrangement_offline, render_arrangement_offline_with_lead, MixBusMode, RenderedAudio,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let pcm_path = args
        .next()
        .ok_or("usage: render_preview <mono-48k.f32.pcm> [out_dir]")?;
    let out_dir = args
        .next()
        .map_or_else(|| PathBuf::from("/tmp/humfolio_preview"), PathBuf::from);
    std::fs::create_dir_all(&out_dir)?;

    let bytes = std::fs::read(pcm_path)?;
    let (samples, tail) = bytes.as_chunks::<4>();
    if !tail.is_empty() {
        return Err("incomplete f32 sample".into());
    }
    let pcm: Vec<f32> = samples.iter().copied().map(f32::from_le_bytes).collect();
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
    let q = quantize_raw_notes(
        "p",
        "d",
        "c",
        &out.raw_notes,
        &QuantizeOptions {
            override_meter: Some(Meter::FourFour),
            allow_sixteenth_grid: true,
            ..Default::default()
        },
    )?;
    let mel = Melody::lock_from_draft(&q.draft, "preview-melody".into(), 1, 0)?;
    let map = build_beat_map_from_quantize(
        "preview-map".into(),
        mel.project_id().to_string(),
        mel.melody_id().to_string(),
        &q,
        0,
    )
    .ok();

    println!(
        "bpm={} pickup={} key={:?} notes={}",
        mel.bpm(),
        mel.pickup_ticks(),
        estimate_key_signature(&mel),
        mel.notes().len()
    );

    for (style, seed) in [
        (Style::PianoBallad, 2u64),
        (Style::LightPop, 2),
        (Style::AcousticGuitar, 2),
        (Style::CityPop, 3),
        (Style::WarmStrings, 2),
        (Style::Cinematic, 2),
    ] {
        let arr = generate_arrangement(
            &mel,
            &ArrangeParams {
                arrangement_id: format!("preview_{style:?}_{seed}"),
                style,
                seed,
                fixed_bars: vec![],
                target_bars: vec![],
                parent: None,
                created_at: 0,
            },
        )?;
        let stem = format!("{:?}_s{seed}", style);
        let chords: Vec<_> = arr
            .chords
            .iter()
            .map(|c| c.chord.display_name(false))
            .collect();

        let guide = render_arrangement_offline_with_lead(
            &mel,
            &arr,
            PlaybackMode::SteadyTempo,
            MixBusMode::GuideAudition,
            None,
            None,
            1,
            None,
            None,
            humfolio_core::LeadTimbre::Piano,
        )?;
        std::fs::write(
            out_dir.join(format!("{stem}_guide.wav")),
            encode_wav_24bit_stereo(&guide)?,
        )?;
        let backing = render_arrangement_offline(
            &mel,
            &arr,
            PlaybackMode::SteadyTempo,
            MixBusMode::PureBacking,
            None,
            None,
            1,
            None,
            None,
        )?;
        std::fs::write(
            out_dir.join(format!("{stem}_backing.wav")),
            encode_wav_24bit_stereo(&backing)?,
        )?;

        let mut mix_kind = "steady";
        let mut vm_peak = 0.0f32;
        let mut vm_rms = 0.0f64;
        if let Some(bm) = map
            .as_ref()
            .filter(|bm| covers_follow_vocal(bm, &mel, Some(&arr)))
        {
            let vocal = render_arrangement_offline(
                &mel,
                &arr,
                PlaybackMode::FollowVocal,
                MixBusMode::VocalMix,
                Some(bm),
                Some(&clip.clip_pcm_48k),
                1,
                None,
                None,
            );
            if let Ok(v) = vocal {
                vm_peak = v.peak_abs;
                vm_rms = f64::from(v.rms_db);
                std::fs::write(
                    out_dir.join(format!("{stem}_vocalmix.wav")),
                    encode_wav_24bit_stereo(&v)?,
                )?;
                mix_kind = "follow_vocal";
            }
        }
        if mix_kind == "steady" {
            // Steady-tempo preview of original vocal clip laid over the steady backing bus.
            let mut stereo = backing.stereo_interleaved.clone();
            for (i, &s) in clip.clip_pcm_48k.iter().enumerate() {
                if i * 2 + 1 < stereo.len() {
                    stereo[i * 2] += s;
                    stereo[i * 2 + 1] += s;
                }
            }
            let raw_peak = stereo.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            let gain = if raw_peak > 0.89 {
                0.89 / raw_peak
            } else {
                1.0
            };
            let scaled: Vec<f32> = stereo.iter().map(|&s| s * gain).collect();
            let peak = raw_peak * gain;
            vm_peak = peak;
            let sum_sq: f64 = scaled.iter().map(|&s| f64::from(s * s)).sum();
            let rms_db = 20.0 * (sum_sq / scaled.len() as f64).sqrt().max(1e-9).log10() as f32;
            vm_rms = f64::from(rms_db);
            let audio = RenderedAudio {
                sample_rate: SAMPLE_RATE,
                channels: 2,
                frame_count: (scaled.len() / 2) as u64,
                stereo_interleaved: scaled,
                peak_abs: peak,
                rms_db: rms_db as f32,
            };
            std::fs::write(
                out_dir.join(format!("{stem}_vocalmix.wav")),
                encode_wav_24bit_stereo(&audio)?,
            )?;
        }

        // Metrics: non-overlapping answer notes in vocal breaths, syncopation lock, pitch mask.
        let in_breath_no_overlap = |on: u64, dur: u64| {
            !mel.notes()
                .iter()
                .any(|n| n.onset_tick < on + dur && on < n.onset_tick + n.duration_tick)
                && mel.notes().windows(2).any(|w| {
                    let gap_s = w[0].onset_tick + w[0].duration_tick;
                    let gap_e = w[1].onset_tick;
                    gap_e - gap_s >= 240 && on >= gap_s && on + dur <= gap_e
                })
        };
        let answer_onsets: std::collections::BTreeSet<u64> = arr
            .tracks
            .iter()
            .filter(|t| t.role != TrackRole::Drums)
            .flat_map(|t| &t.events)
            .filter(|e| in_breath_no_overlap(e.onset_tick, e.duration_tick))
            .map(|e| e.onset_tick)
            .collect();

        let sync_landings: Vec<u64> = mel
            .notes()
            .iter()
            .filter(|n| n.onset_tick % 480 != 0 && n.duration_tick >= 180)
            .map(|n| n.onset_tick)
            .collect();
        let locked = sync_landings
            .iter()
            .filter(|&&l| {
                arr.tracks.iter().any(|t| {
                    matches!(t.role, TrackRole::Bass | TrackRole::Drums)
                        && t.events.iter().any(|e| {
                            (t.role != TrackRole::Drums || e.pitch == 36)
                                && e.onset_tick.abs_diff(l) <= 90
                        })
                })
            })
            .count();

        println!(
            "{stem}: chords={chords:?} guide_rms={:.1}dB backing_rms={:.1}dB backing_pk={:.2} vm_rms={:.1}dB vm_pk={:.2} breath_answer_onsets={} sync_locked={}/{} vocalmix={mix_kind}",
            guide.rms_db,
            backing.rms_db,
            backing.peak_abs,
            vm_rms,
            vm_peak,
            answer_onsets.len(),
            locked,
            sync_landings.len(),
        );
    }
    Ok(())
}
