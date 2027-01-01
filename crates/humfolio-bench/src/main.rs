#![forbid(unsafe_code)]
#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "Synthetic signals span at most 120 seconds and PCM is clamped before narrowing."
)]
mod fixture;
mod metrics;
use fixture::{Case, Fixture};
use humfolio_core::{
    arrange::{generate_arrangement, ArrangeParams},
    quantize::{build_beat_map_from_quantize, QuantizeOptions},
    ErrorCode, Melody, OriginKind, PlaybackMode, Style, POLICY,
};
use humfolio_infer::{
    evaluate_k2a, evaluate_k2b_meter, evaluate_k2b_rhythm, raw_notes_to_eval, LocalYinTranscriber,
    ModelConfig, Transcriber,
};
use humfolio_media::{decode_bytes_to_48k, prepare_clip_selection};
use humfolio_score::{
    encode_wav_24bit_stereo, export_midi, export_musicxml, inspect_wav_header,
    parse_midi_melody_roundtrip, parse_musicxml_melody_roundtrip, render_staff_svg,
};
use humfolio_synth::{render_arrangement_offline, MixBusMode};
use metrics::{edits, harmony, rounded};
use serde_json::{json, Value};
use std::{sync::atomic::AtomicBool, time::Instant};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn score(case: &Case, seconds: u32) -> Result<(Value, [u128; 3])> {
    let Fixture {
        wav,
        notes,
        mut score,
        meter,
        downbeat,
        pickup,
    } = case.generate(seconds);
    let now = Instant::now();
    let decoded = decode_bytes_to_48k(wav, Some("wav"))?;
    if decoded.frame_count != 48000 * u64::from(seconds) || decoded.channels != 1 {
        return Err("decoder changed frame count or channel count".into());
    }
    let mut row = json!({"id":case.id,"frames":decoded.frame_count,"negative":notes.is_empty(),"free_tempo":case.drift!=0});
    let clip = prepare_clip_selection(
        &decoded,
        "p",
        "c",
        0,
        decoded.frame_count,
        OriginKind::Imported,
        1,
    );
    let raw = clip.as_ref().map_err(Clone::clone).and_then(|clip| {
        row["overtrim_frames"] = json!(clip
            .trimmed_leading_silence_frames
            .saturating_sub(fixture::LEAD));
        LocalYinTranscriber.transcribe(clip, &ModelConfig::default(), &AtomicBool::new(false))
    });
    let raw = match raw {
        Ok(r) => r.raw_notes,
        Err(e) if e.code == ErrorCode::NoVoice => vec![],
        Err(e) => return Err(e.into()),
    };
    row["voice_error"] = json!(notes.is_empty() != raw.is_empty());
    if notes.is_empty() {
        return Ok((row, [0; 3]));
    }
    let estimates = raw_notes_to_eval(&raw);
    row["edits"] = edits(&notes, &estimates, seconds);
    row["onset_f1"] = json!(rounded(evaluate_k2a(&notes, &estimates, false).f1));
    row["offset_f1"] = json!(rounded(evaluate_k2a(&notes, &estimates, true).f1));
    if raw.is_empty() {
        return Ok((row, [0; 3]));
    }
    let q = humfolio_infer::quantize_clip(
        "p",
        "d",
        "c",
        &raw,
        &QuantizeOptions {
            allow_sixteenth_grid: true,
            ..Default::default()
        },
        &clip?,
    )?;
    let mel = Melody::lock_from_draft(&q.draft, "m".into(), 1, 1)?;
    let draft_us = now.elapsed().as_micros();
    row["meter_and_downbeat"] = json!(evaluate_k2b_meter(meter, downbeat, &q.draft));
    let mut aligned = q.draft.notes.clone();
    for n in &mut aligned {
        n.onset_tick += pickup;
    }
    for n in &mut score {
        n.onset_tick += q.draft.pickup_ticks;
    }
    row["rhythm_f1"] = json!(rounded(evaluate_k2b_rhythm(&score, &aligned).f1));
    row["score_hash"] = json!(mel.content_hash());
    row["residual_p95_ms"] = json!(q.residual_p95_ms.map(rounded));
    if let Ok(map) = build_beat_map_from_quantize("b".into(), "p".into(), "m".into(), &q, 1) {
        let mut errors: Vec<_> = notes
            .iter()
            .enumerate()
            .filter_map(|(i, n)| {
                let tick = score[i].onset_tick - q.draft.pickup_ticks;
                if map.anchors().iter().any(|a| a.tick == tick) {
                    return None;
                }
                Some((map.frame_at(tick)? as f64 / 48. - n.onset_sec * 1000.).abs())
            })
            .collect();
        errors.sort_by(f64::total_cmp);
        row["independent_beats"] = json!(errors.len());
        row["beat_p95_ms"] = json!(errors
            .get((errors.len() * 95).div_ceil(100).saturating_sub(1))
            .copied()
            .map(rounded));
    }
    let params = ArrangeParams {
        arrangement_id: "a".into(),
        style: Style::LightPop,
        seed: 41,
        fixed_bars: vec![],
        target_bars: vec![],
        parent: None,
        created_at: 1,
    };
    let then = Instant::now();
    let arr = generate_arrangement(&mel, &params)?;
    let render = |vocal: Option<&[f32]>| {
        render_arrangement_offline(
            &mel,
            &arr,
            PlaybackMode::SteadyTempo,
            MixBusMode::PureBacking,
            None,
            vocal,
            1,
            None,
            None,
        )
    };
    let audio = render(None)?;
    let backing_us = then.elapsed().as_micros();
    let total_us = now.elapsed().as_micros();
    if !matches!(render(Some(&[0.1])), Err(e) if e.code==ErrorCode::ExportFailed) {
        return Err("vocal bus leak".into());
    }
    if !audio
        .stereo_interleaved
        .iter()
        .all(|s| s.is_finite() && s.abs() < 1.)
        || audio.peak_abs <= 0.
    {
        return Err("invalid backing PCM".into());
    }
    let hdr = inspect_wav_header(&encode_wav_24bit_stereo(&audio)?)?;
    if hdr.frame_count != audio.frame_count
        || hdr.bits_per_sample != 24
        || hdr.channels != 2
        || hdr.sample_rate != 48000
    {
        return Err("invalid WAV".into());
    }
    let xml = export_musicxml(&mel, Some(&arr.chords), "HL")?;
    mel.verify_external_roundtrip(&parse_musicxml_melody_roundtrip(&xml)?)?;
    mel.verify_external_roundtrip(
        &parse_midi_melody_roundtrip(&export_midi(&mel, Some(&arr), "HL")?)?.melody_notes,
    )?;
    let staff = render_staff_svg(&mel, Some(&arr.chords), "HL", 4)?;
    if staff.matches("data-event-id=").count() < mel.notes().len() {
        return Err("lost note in staff".into());
    }
    let re = generate_arrangement(
        &mel,
        &ArrangeParams {
            target_bars: vec![1],
            parent: Some(&arr),
            seed: 42,
            ..params
        },
    )?;
    for t in &arr.tracks {
        let other = re
            .tracks
            .iter()
            .find(|x| x.role == t.role)
            .ok_or("lost backing role")?;
        if t.events
            .iter()
            .filter(|e| e.bar_index != 1)
            .ne(other.events.iter().filter(|e| e.bar_index != 1))
        {
            return Err("exterior events changed".into());
        }
    }
    row["harmony"] = harmony(&mel, &arr);
    row["peak"] = json!(rounded(f64::from(audio.peak_abs)));
    row["silence_ratio"] = json!(metrics::ratio(
        audio
            .stereo_interleaved
            .iter()
            .filter(|s| s.abs() < 1e-6)
            .count(),
        audio.stereo_interleaved.len()
    ));
    row["verified"] = json!([
        "pure_backing",
        "pcm",
        "wav",
        "xml",
        "midi",
        "staff_events",
        "local_freeze"
    ]);
    Ok((row, [draft_us, backing_us, total_us]))
}

fn current_rss_kib() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
        line.split_whitespace().nth(1)?.parse::<u64>().ok()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let pid = std::process::id().to_string();
        let out = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &pid])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        String::from_utf8(out.stdout)
            .ok()?
            .trim()
            .parse::<u64>()
            .ok()
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_else(|| "dev".into());
    let mut cases: Vec<Case> = serde_json::from_str(match mode.as_str() {
        "dev" | "stress" | "perf" => include_str!("../fixtures/dev/cases.json"),
        "holdout" => include_str!("../fixtures/holdout/cases.json"),
        "adversarial" => include_str!("../fixtures/adversarial/cases.json"),
        _ => return Err("usage: humfolio-bench [dev|adversarial|holdout|perf|stress]".into()),
    })?;
    if args.next().is_some() {
        return Err("unexpected argument".into());
    }
    if mode == "dev" {
        cases.extend(serde_json::from_str::<Vec<Case>>(include_str!(
            "../fixtures/adversarial/cases.json"
        ))?);
    }
    let mut rows = vec![];
    if mode == "perf" || mode == "stress" {
        let mut case = cases.into_iter().next().ok_or("no performance fixture")?;
        let stress = mode == "stress";
        for &s in if stress { &[6][..] } else { &[30, 120][..] } {
            let mut times = [vec![], vec![], vec![]];
            let warmup = if stress { 50 } else { 1 };
            let rounds = if stress { 100 } else { 20 };
            let total = warmup + rounds;
            let mut rss_early = None;
            let mut rss_baseline = None;
            let mut rss_mid = None;
            let mut rss_end = None;
            let mut rss_peak: Option<u64> = None;
            for i in 1..=total {
                case.pitches.rotate_left(1);
                let (r, us) = score(&case, s)?;
                if r["verified"].is_null() {
                    return Err("incomplete benchmark round".into());
                }
                if i > warmup {
                    for (out, x) in times.iter_mut().zip(us) {
                        out.push(x);
                    }
                }
                if stress && (i % 10 == 0 || i == total) {
                    if let Some(rss) = current_rss_kib() {
                        rss_peak = Some(rss_peak.map_or(rss, |p| p.max(rss)));
                        if i == 10 {
                            rss_early = Some(rss);
                        }
                        if i == warmup {
                            rss_baseline = Some(rss);
                        }
                        if i == warmup + rounds / 2 {
                            rss_mid = Some(rss);
                        }
                        if i == total {
                            rss_end = Some(rss);
                        }
                    }
                }
                eprintln!("round {i}/{total} {s}s");
            }
            let p95 = times.map(|mut v| {
                v.sort_unstable();
                v[(v.len() * 95).div_ceil(100) - 1]
            });
            let mut entry = json!({"seconds":s,"rounds":rounds,"draft_us_p95":p95[0],"backing_us_p95":p95[1],"pipeline_us_p95":p95[2]});
            if stress {
                let growth_pct = match (rss_baseline, rss_end) {
                    (Some(base), Some(end)) if base > 0 => {
                        Some(rounded((end as f64 - base as f64) * 100.0 / base as f64))
                    }
                    _ => None,
                };
                entry["warmup_rounds"] = json!(warmup);
                entry["rss_kib_early"] = json!(rss_early);
                entry["rss_kib_baseline"] = json!(rss_baseline);
                entry["rss_kib_mid"] = json!(rss_mid);
                entry["rss_kib_end"] = json!(rss_end);
                entry["rss_kib_peak"] = json!(rss_peak);
                entry["rss_growth_pct"] = json!(growth_pct);
                if rss_peak.is_some_and(|peak| peak > 2 * 1024 * 1024) {
                    return Err("peak RSS exceeded 2 GiB budget".into());
                }
                if let Some(pct) = growth_pct.filter(|&p| p > 10.0) {
                    return Err(format!(
                        "RSS grew {pct:.2}% (> 10% budget) across {rounds} steady-state rounds"
                    )
                    .into());
                }
            }
            rows.push(entry);
        }
    } else {
        eprintln!("synthetic-dev / unverified for human release\ncase       onset   offset  rhythm  edits/min");
        for c in cases {
            let (r, _) = score(&c, 6)?;
            eprintln!(
                "{:<12} {:<7} {:<7} {:<7} {}{}",
                c.id,
                r["onset_f1"],
                r["offset_f1"],
                r["rhythm_f1"],
                r["edits"]["per_min"],
                if r["voice_error"] == true {
                    " VOICE ERROR"
                } else {
                    ""
                }
            );
            rows.push(r);
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(
            &json!({"policy":POLICY,"split":mode,"evidence":"synthetic-dev / unverified for human release","results":rows})
        )?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_scoring_is_deterministic_across_repeated_runs() {
        let cases: Vec<Case> =
            serde_json::from_str(include_str!("../fixtures/dev/cases.json")).unwrap();
        for case in &cases {
            let (first, _) = score(case, 6).unwrap();
            let (second, _) = score(case, 6).unwrap();
            assert_eq!(first, second, "non-deterministic output for {}", case.id);
        }
    }
}
