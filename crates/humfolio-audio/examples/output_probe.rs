#![forbid(unsafe_code)]
//! Silent, output-only device exercise. Does not open the microphone or
//! modify any system volume. Run with 1800 for a 30-minute output soak.
use humfolio_audio::{AudioPlayer, PlaybackMix};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let seconds = std::env::args()
        .nth(1)
        .map(|s| s.parse::<u64>())
        .transpose()?
        .unwrap_or(3);
    if !(1..=86400).contains(&seconds) {
        return Err("usage: output_probe [seconds 1-86400]".into());
    }
    let pcm = Arc::new(vec![0.0; 2 * 48_000]);
    let mix = |gain| PlaybackMix::from_stems((0..9).map(|_| (Arc::clone(&pcm), gain)).collect());
    let player = AudioPlayer::prepare_mix_48k(mix(1.), 0, Some((0, 48_000)), None)?;
    if player.current_frame_48k() != 0 || player.is_playing() {
        return Err("preparation consumed queued samples".into());
    }
    player.activate()?;
    let start = Instant::now();
    let mut peak_p99 = 0.0_f64;
    let mut previous = 0;
    let mut last_change = start;
    let mut switches = 0;
    while start.elapsed() < Duration::from_secs(seconds) {
        std::thread::sleep(Duration::from_millis(100));
        let frame = player.current_frame_48k();
        if frame != previous {
            last_change = Instant::now();
            previous = frame;
        }
        if !player.is_playing() || last_change.elapsed() >= Duration::from_secs(1) {
            return Err("device stopped advancing the playback clock".into());
        }
        player.replace_mix(mix(if switches % 2 == 0 { 0. } else { 1. }))?;
        switches += 1;
        peak_p99 = peak_p99.max(player.metrics().p99_block_fraction);
    }
    let results = player.metrics();
    player.stop();
    println!("output-only seconds={seconds} switches={switches} blocks={} underrun_frames={} max_window_p99_fraction={peak_p99:.6}",
        results.callbacks_executed,results.playback_underruns);
    if results.callbacks_executed == 0 || results.playback_underruns != 0 || peak_p99 >= 0.25 {
        return Err("silent output probe failed".into());
    }
    Ok(())
}
