//! Command-line probe and headless simulation driver sharing `mediafacet-engine`.
//!
//! All playback runs through `NullSink` with `audible_output = false`. This CLI never opens
//! audio hardware and never claims audible playback.

use mediafacet_core::segment::{Segment, SegmentId};
use mediafacet_core::time::{MediaTime, Rounding, TimeBase};
use mediafacet_decode::SourceHint;
use mediafacet_engine::{
    CapabilityState, ENGINE_CAPABILITIES, MediaInput, NullSink, PlaybackState, Session,
    SessionLimits,
};
use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

const SELF_TEST_RATE: u32 = 48_000;
const SELF_TEST_CHANNELS: usize = 2;
const SELF_TEST_TOTAL_FRAMES: usize = 60_000;
const SELF_TEST_BURST_LEN: usize = 1_200;
const WAVE_SCALE: i64 = 10_000;

struct BurstSpec {
    start: usize,
    amp: i64,
    left: (usize, usize, i64),
    right: (usize, usize, i64),
}

const SELF_TEST_BURSTS: &[BurstSpec] = &[
    BurstSpec {
        start: 4_800,
        amp: 20_000,
        left: (60, 32, 1),
        right: (40, 30, -1),
    },
    BurstSpec {
        start: 24_000,
        amp: 22_000,
        left: (48, 30, 1),
        right: (48, 24, -1),
    },
    BurstSpec {
        start: 48_000,
        amp: 18_000,
        left: (40, 24, 1),
        right: (60, 32, 1),
    },
];

fn parabolic_wave(index: usize, period: usize) -> i64 {
    let half = (period / 2) as i64;
    let phase = (index % period) as i64;
    if phase < half {
        (4 * phase * (half - phase) * WAVE_SCALE) / (half * half)
    } else {
        let q = phase - half;
        -((4 * q * (half - q) * WAVE_SCALE) / (half * half))
    }
}

fn generate_self_test_wav() -> Vec<u8> {
    let mut samples = vec![0i16; SELF_TEST_TOTAL_FRAMES * SELF_TEST_CHANNELS];
    let env_den = (SELF_TEST_BURST_LEN as i64) * (SELF_TEST_BURST_LEN as i64);
    for burst in SELF_TEST_BURSTS {
        for i in 0..SELF_TEST_BURST_LEN {
            let i64_i = i as i64;
            let env_num = 4 * i64_i * (SELF_TEST_BURST_LEN as i64 - i64_i);
            let left_carrier =
                parabolic_wave(i, burst.left.0) + burst.left.2 * parabolic_wave(i, burst.left.1);
            let right_carrier =
                burst.right.2 * parabolic_wave(i, burst.right.0) + parabolic_wave(i, burst.right.1);
            let left_val = (left_carrier * burst.amp * env_num) / (2 * WAVE_SCALE * env_den);
            let right_val = (right_carrier * burst.amp * env_num) / (2 * WAVE_SCALE * env_den);
            let frame = burst.start + i;
            samples[frame * 2] = left_val.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
            samples[frame * 2 + 1] =
                right_val.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
        }
    }

    let pcm_len = samples.len() * 2;
    let block_align = (SELF_TEST_CHANNELS * 2) as u16;
    let byte_rate = SELF_TEST_RATE * u32::from(block_align);
    let data_size = pcm_len as u32;
    let riff_size = 36 + data_size;
    let mut wav = Vec::with_capacity(44 + pcm_len);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&(SELF_TEST_CHANNELS as u16).to_le_bytes());
    wav.extend_from_slice(&SELF_TEST_RATE.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_size.to_le_bytes());
    for s in samples {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    wav
}

fn ms_time(ms: i64) -> Result<MediaTime, String> {
    let base = TimeBase::from_rate(1_000).map_err(|e| e.to_string())?;
    MediaTime::new(ms, base).map_err(|e| e.to_string())
}

fn window_rms(samples: &[f32], channels: usize, start_frame: usize, frames: usize) -> f64 {
    let mut sum_sq = 0.0f64;
    let mut count = 0usize;
    for frame in start_frame..start_frame.saturating_add(frames) {
        let base = frame * channels;
        if base + channels > samples.len() {
            break;
        }
        for ch in 0..channels {
            let v = f64::from(samples[base + ch]);
            sum_sq += v * v;
            count += 1;
        }
    }
    if count == 0 {
        0.0
    } else {
        (sum_sq / count as f64).sqrt()
    }
}

fn print_usage() {
    println!(
        "\
mediafacet - MediaFacet headless probe and simulation CLI (audible_output=false)

USAGE:
  mediafacet probe --self-test
  mediafacet probe <path>
  mediafacet simulate --self-test
  mediafacet simulate <path> [--seek-ms <ms>...] [--volume <0.0..=1.0>] [--segment-ms <start>:<end>]
  mediafacet --help"
    );
}

fn print_capabilities() {
    for cap in ENGINE_CAPABILITIES {
        match cap.state {
            CapabilityState::Available => {
                println!("capability.{:?}=available", cap.capability);
            }
            CapabilityState::Degraded { reason, fallback } => {
                println!(
                    "capability.{:?}=degraded({reason:?}; fallback={fallback})",
                    cap.capability
                );
            }
            CapabilityState::Unavailable { reason } => {
                println!("capability.{:?}=unavailable({reason:?})", cap.capability);
            }
        }
    }
}

fn run_probe(args: &[String]) -> Result<(), String> {
    if args.len() != 1 {
        return Err("usage: mediafacet probe (--self-test | <path>)".to_owned());
    }
    let session = Session::new(SessionLimits::default(), NullSink::new())
        .map_err(|e| format!("failed to create session: {e}"))?;
    let label = if args[0] == "--self-test" {
        let wav = generate_self_test_wav();
        session
            .open(
                MediaInput::from_bytes(wav),
                SourceHint::new().with_extension("wav"),
            )
            .map_err(|e| format!("open failed: {e}"))?;
        "synthetic-wav-self-test".to_owned()
    } else {
        let path = PathBuf::from(&args[0]);
        session
            .open_path(&path)
            .map_err(|e| format!("open failed: {e}"))?;
        path.display().to_string()
    };

    let snap = session.wait_settled();
    if snap.state != PlaybackState::Ready {
        let err = snap
            .last_error
            .map_or_else(|| format!("state {:?}", snap.state), |e| e.to_string());
        let _ = session.close();
        return Err(format!("probe failed for '{label}': {err}"));
    }

    let summary = snap.summary.as_ref().ok_or("missing probe summary")?;
    let fmt = snap.format.ok_or("missing audio format")?;
    let track = snap.selected_track.ok_or("missing selected track")?;
    let duration_frames = track
        .track
        .duration
        .and_then(|d| d.to_frames(fmt.sample_rate, Rounding::Floor).ok())
        .map(|f| f.get().to_string())
        .unwrap_or_else(|| "unknown".to_owned());

    println!("command=probe");
    println!("source={label}");
    println!("output_mode={:?}", snap.output_mode);
    println!("audible_output={}", snap.audible_output);
    println!("container={:?}", summary.container);
    println!("codec={:?}", fmt.codec);
    println!("sample_rate={}", fmt.sample_rate);
    println!("channels={}", fmt.channels);
    println!(
        "bits_per_sample={}",
        fmt.bits_per_sample
            .map_or_else(|| "lossy".to_owned(), |b| b.to_string())
    );
    println!("duration_frames={duration_frames}");
    println!("selected_track={}", summary.selected_track.get());
    println!("track_count={}", summary.tracks.len());
    println!("probe_bytes_read={}", summary.bytes_read);
    print_capabilities();

    session.close().map_err(|e| format!("close failed: {e}"))?;
    Ok(())
}

fn run_simulate_self_test() -> Result<(), String> {
    let wav = generate_self_test_wav();
    let sink = NullSink::with_tap_capacity(128_000);
    let session = Session::new(SessionLimits::default(), sink.clone())
        .map_err(|e| format!("session creation failed: {e}"))?;

    // 1. Open synthetic non-musical WAV pulse signal.
    session
        .open(
            MediaInput::from_bytes(wav),
            SourceHint::new().with_extension("wav"),
        )
        .map_err(|e| format!("open failed: {e}"))?;
    let ready = session.wait_settled();
    if ready.state != PlaybackState::Ready || ready.audible_output {
        return Err(format!(
            "unexpected ready snapshot: state={:?}, audible_output={}",
            ready.state, ready.audible_output
        ));
    }

    // 2. Play initial window at full volume (1.0), then seek to burst #2 (500 ms = frame 24_000).
    session.play().map_err(|e| e.to_string())?;
    let _ = session.wait_settled();
    let _ = session.advance_frames(1_024).map_err(|e| e.to_string())?;

    session.seek(ms_time(500)?).map_err(|e| e.to_string())?;
    let after_seek = session.wait_settled();
    if after_seek.state != PlaybackState::Playing {
        return Err(format!(
            "expected Playing after seek, got {:?}",
            after_seek.state
        ));
    }
    let seek_gen = after_seek.generation;
    let mut rendered_burst = 0usize;
    while rendered_burst < SELF_TEST_BURST_LEN {
        let step = session
            .advance_frames(SELF_TEST_BURST_LEN - rendered_burst)
            .map_err(|e| e.to_string())?;
        if step == 0 {
            break;
        }
        rendered_burst += step;
    }
    let full_samples = sink.tapped_samples_for_generation(seek_gen);
    let full_rms = window_rms(&full_samples, SELF_TEST_CHANNELS, 0, SELF_TEST_BURST_LEN);
    if full_rms < 0.15 {
        return Err(format!(
            "expected strong pulse energy right after 500 ms seek, got rms={full_rms}"
        ));
    }

    // 3. Pause-then-seek to burst #2 at half volume (0.5): must stay Paused and submit 0 frames.
    session.pause().map_err(|e| e.to_string())?;
    session.set_volume(0.5).map_err(|e| e.to_string())?;
    session.seek(ms_time(500)?).map_err(|e| e.to_string())?;
    let paused_seek = session.wait_settled();
    if paused_seek.state != PlaybackState::Paused {
        return Err(format!(
            "pause-then-seek must stay Paused, got {:?}",
            paused_seek.state
        ));
    }
    let half_gen = paused_seek.generation;
    if sink.frames_for_generation(half_gen) != 0 {
        return Err("pause-then-seek submitted frames while paused".to_owned());
    }

    // 4. Resume at 0.5 volume and drain naturally through burst #2 and #3 to Ended.
    session.play().map_err(|e| e.to_string())?;
    let _ = session.wait_settled();
    loop {
        let s = session.snapshot();
        if s.state == PlaybackState::Ended {
            break;
        }
        if s.state != PlaybackState::Playing {
            return Err(format!("unexpected state during drain: {:?}", s.state));
        }
        let step = session.advance_frames(1_024).map_err(|e| e.to_string())?;
        if step == 0 && session.snapshot().state == PlaybackState::Ended {
            break;
        }
    }
    let half_samples = sink.tapped_samples_for_generation(half_gen);
    let half_rms = window_rms(&half_samples, SELF_TEST_CHANNELS, 0, SELF_TEST_BURST_LEN);
    if (half_rms - full_rms * 0.5).abs() > 1e-4 {
        return Err(format!(
            "half-volume gain mismatch: full_rms={full_rms}, half_rms={half_rms}"
        ));
    }

    // 5. Verify mute (0.0) and invalid volume rejection.
    if session.set_volume(f32::NAN).is_ok()
        || session.set_volume(f32::INFINITY).is_ok()
        || session.set_volume(-0.1).is_ok()
        || session.set_volume(1.1).is_ok()
    {
        return Err("invalid volume was not rejected".to_owned());
    }
    session.set_volume(0.0).map_err(|e| e.to_string())?;
    session.seek(ms_time(500)?).map_err(|e| e.to_string())?;
    let mute_paused = session.wait_settled();
    let mute_gen = mute_paused.generation;
    session.play().map_err(|e| e.to_string())?;
    let _ = session.wait_settled();
    let mut mute_rendered = 0usize;
    while mute_rendered < SELF_TEST_BURST_LEN {
        let step = session
            .advance_frames(SELF_TEST_BURST_LEN - mute_rendered)
            .map_err(|e| e.to_string())?;
        if step == 0 {
            break;
        }
        mute_rendered += step;
    }
    let mute_samples = sink.tapped_samples_for_generation(mute_gen);
    if mute_samples.is_empty() || mute_samples.iter().any(|&v| v != 0.0) {
        return Err("mute volume produced non-zero PCM".to_owned());
    }

    // 6. Stop joins worker and returns Idle; Close finishes cleanly.
    session.stop().map_err(|e| e.to_string())?;
    let stopped = session.snapshot();
    if stopped.state != PlaybackState::Idle || stopped.worker_alive {
        return Err(format!(
            "stop did not clean up worker: state={:?}, worker_alive={}",
            stopped.state, stopped.worker_alive
        ));
    }
    session.close().map_err(|e| e.to_string())?;

    let stats = sink.stats();
    println!("command=simulate");
    println!("source=synthetic-wav-self-test");
    println!("output_mode={:?}", stopped.output_mode);
    println!("audible_output={}", stopped.audible_output);
    println!("full_volume_burst_rms={full_rms:.6}");
    println!("half_volume_burst_rms={half_rms:.6}");
    println!("mute_samples_checked={}", mute_samples.len());
    println!("total_rendered_frames={}", stats.total_rendered_frames);
    println!("peak_queued_frames={}", stopped.peak_queued_frames);
    println!("peak_queued_bytes={}", stopped.peak_queued_bytes);
    println!(
        "discarded_prefix_frames={}",
        stopped.discarded_prefix_frames
    );
    println!("worker_alive_after_stop={}", stopped.worker_alive);
    println!("self_test=PASS");
    Ok(())
}

fn run_simulate_path(args: &[String]) -> Result<(), String> {
    let path = PathBuf::from(&args[0]);
    let mut seeks_ms: Vec<i64> = Vec::new();
    let mut volume: f32 = 1.0;
    let mut segment_ms: Option<(i64, i64)> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--seek-ms" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or("missing integer argument after --seek-ms")?;
                let ms: i64 = raw
                    .parse()
                    .map_err(|_| format!("invalid --seek-ms value '{raw}'"))?;
                seeks_ms.push(ms);
            }
            "--volume" => {
                i += 1;
                let raw = args.get(i).ok_or("missing float argument after --volume")?;
                volume = raw
                    .parse()
                    .map_err(|_| format!("invalid --volume value '{raw}'"))?;
            }
            "--segment-ms" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or("missing <start>:<end> argument after --segment-ms")?;
                let (s, e) = raw
                    .split_once(':')
                    .ok_or("expected --segment-ms <start>:<end>")?;
                let start: i64 = s
                    .parse()
                    .map_err(|_| format!("invalid segment start '{s}'"))?;
                let end: i64 = e
                    .parse()
                    .map_err(|_| format!("invalid segment end '{e}'"))?;
                segment_ms = Some((start, end));
            }
            other => return Err(format!("unknown simulate option '{other}'")),
        }
        i += 1;
    }

    let sink = NullSink::new();
    let session = Session::new(SessionLimits::default(), sink.clone())
        .map_err(|e| format!("failed to create session: {e}"))?;
    session
        .set_volume(volume)
        .map_err(|e| format!("invalid volume: {e}"))?;
    session
        .open_path(&path)
        .map_err(|e| format!("open failed: {e}"))?;
    let ready = session.wait_settled();
    if ready.state != PlaybackState::Ready {
        let err = ready
            .last_error
            .map_or_else(|| format!("state {:?}", ready.state), |e| e.to_string());
        let _ = session.close();
        return Err(format!("failed to open '{}': {err}", path.display()));
    }

    if let Some((start_ms, end_ms)) = segment_ms {
        let track = ready.selected_track.ok_or("missing selected track")?.track;
        let seg = Segment::new(
            SegmentId::new(1).map_err(|e| e.to_string())?,
            track,
            ms_time(start_ms)?,
            ms_time(end_ms)?,
        )
        .map_err(|e| format!("invalid segment: {e}"))?;
        session
            .set_segment(Some(seg))
            .map_err(|e| format!("set_segment failed: {e}"))?;
        let _ = session.wait_settled();
    }

    // Apply all requested positions while paused. The final position may
    // legitimately be the track or segment end, with zero frames to render.
    for ms in seeks_ms {
        session.poll_events();
        session
            .seek(ms_time(ms)?)
            .map_err(|e| format!("seek({ms}ms) failed: {e}"))?;
        let settled = session.wait_settled();
        if settled.state != PlaybackState::Paused {
            let _ = session.close();
            return Err(format!(
                "seek({ms}ms) entered unexpected state {:?}",
                settled.state
            ));
        }
    }

    session.play().map_err(|e| e.to_string())?;
    loop {
        let snap = session.snapshot();
        match snap.state {
            PlaybackState::Ended => break,
            PlaybackState::Playing => {
                let _ = session.advance_frames(1_024).map_err(|e| e.to_string())?;
            }
            PlaybackState::Buffering => {
                let _ = session.wait_settled();
            }
            other => {
                let err = snap
                    .last_error
                    .map_or_else(|| format!("unexpected state {other:?}"), |e| e.to_string());
                let _ = session.close();
                return Err(format!("simulation failed: {err}"));
            }
        }
    }

    let ended = session.snapshot();
    let fmt = ended.format.ok_or("missing format")?;
    let summary = ended.summary.as_ref().ok_or("missing summary")?;
    let stats = sink.stats();

    session.stop().map_err(|e| e.to_string())?;
    let stopped = session.snapshot();
    session.close().map_err(|e| e.to_string())?;

    println!("command=simulate");
    println!("source={}", path.display());
    println!("output_mode={:?}", ended.output_mode);
    println!("audible_output={}", ended.audible_output);
    println!("container={:?}", summary.container);
    println!("codec={:?}", fmt.codec);
    println!("sample_rate={}", fmt.sample_rate);
    println!("channels={}", fmt.channels);
    println!("volume={:.3}", ended.volume);
    println!("final_state={:?}", ended.state);
    println!("total_rendered_frames={}", stats.total_rendered_frames);
    println!("discarded_prefix_frames={}", ended.discarded_prefix_frames);
    println!("peak_queued_frames={}", ended.peak_queued_frames);
    println!("peak_queued_bytes={}", ended.peak_queued_bytes);
    println!("worker_alive_after_stop={}", stopped.worker_alive);
    Ok(())
}

fn run_simulate(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("usage: mediafacet simulate (--self-test | <path> [options])".to_owned());
    }
    if args.len() == 1 && args[0] == "--self-test" {
        run_simulate_self_test()
    } else {
        run_simulate_path(args)
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_usage();
        return ExitCode::SUCCESS;
    }

    let result = match args[0].as_str() {
        "probe" => run_probe(&args[1..]),
        "simulate" => run_simulate(&args[1..]),
        other => {
            eprintln!("error: unknown subcommand '{other}'");
            print_usage();
            return ExitCode::from(2);
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simulation_accepts_the_segment_end_and_rejects_positions_past_it() {
        let fixture = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../crates/mediafacet-decode/tests/fixtures/pulse.flac"
        );
        let simulate = |ms: &str| {
            run_simulate_path(
                &[fixture, "--segment-ms", "100:500", "--seek-ms", ms].map(String::from),
            )
        };
        simulate("500").unwrap();
        assert!(
            simulate("501")
                .unwrap_err()
                .contains("outside track or active segment")
        );
    }
}
