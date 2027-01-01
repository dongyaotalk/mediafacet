//! Deterministic zero-sleep integration tests for `mediafacet-engine`.
//!
//! All tests use synthetic non-musical PCM signals or M04 synthetic fixtures and a
//! controllable `NullSink`, without depending on real audio devices or `thread::sleep`.

use mediafacet_core::TimelineError;
use mediafacet_core::clock::{ClockKey, ClockState, Confidence};
use mediafacet_core::segment::{Segment, SegmentId, SourceId, Track, TrackId};
use mediafacet_core::time::{FrameCount, MediaTime, Rounding, TimeBase};
use mediafacet_decode::SourceHint;
use mediafacet_engine::{
    BoundedEventQueue, CapabilityReason, CapabilityState, CommandKind, CommandOutcome,
    EngineCapability, EngineError, HARD_MAX_BUFFER_BYTES, HARD_MAX_BUFFER_MS, HARD_MAX_EVENT_QUEUE,
    MediaInput, NullSink, OutputMode, PlaybackState, RequestId, Session, SessionEvent,
    SessionLimits, query_engine_capability,
};
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: usize = 2;
const TOTAL_FRAMES: usize = 60_000;
const BURST_LEN: usize = 1_200;
const WAVE_SCALE: i64 = 10_000;

struct BurstSpec {
    start: usize,
    amp: i64,
    left: (usize, usize, i64),
    right: (usize, usize, i64),
}

const BURSTS: &[BurstSpec] = &[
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

fn generate_pulse_pcm_i16() -> Vec<i16> {
    let mut samples = vec![0i16; TOTAL_FRAMES * CHANNELS];
    let env_den = (BURST_LEN as i64) * (BURST_LEN as i64);
    for burst in BURSTS {
        for i in 0..BURST_LEN {
            let i64_i = i as i64;
            let env_num = 4 * i64_i * (BURST_LEN as i64 - i64_i);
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
    samples
}

fn build_wav_s16le(sample_rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
    let data_size = (samples.len() * 2) as u32;
    let block_align = channels * 2;
    let byte_rate = sample_rate * u32::from(block_align);
    let riff_size = 36 + data_size;
    let mut out = Vec::with_capacity(44 + data_size as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size.to_le_bytes());
    for &sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

fn at_ms(ms: i64) -> MediaTime {
    MediaTime::new(ms, TimeBase::from_rate(1_000).unwrap()).unwrap()
}

fn at_frame(frame: i64, rate: u32) -> MediaTime {
    FrameCount::new(frame).unwrap().at_rate(rate).unwrap()
}

fn decode_fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../mediafacet-decode/tests/fixtures")
        .join(name)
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

fn drain_to_end(session: &Session, step_frames: usize) {
    loop {
        let snap = session.snapshot();
        match snap.state {
            PlaybackState::Ended => break,
            PlaybackState::Buffering => {
                let _ = session.wait_settled();
            }
            PlaybackState::Playing => {
                let _ = session.advance_frames(step_frames).unwrap();
            }
            other => panic!("unexpected state during drain_to_end: {other:?}"),
        }
    }
}

#[derive(Default)]
struct ReadGateState {
    armed: bool,
    blocked: bool,
    released: bool,
}

#[derive(Clone, Default)]
struct ReadGate {
    state: Arc<(Mutex<ReadGateState>, Condvar)>,
}

impl ReadGate {
    fn arm(&self) {
        let (lock, cv) = &*self.state;
        let mut st = lock.lock().unwrap();
        st.armed = true;
        st.blocked = false;
        st.released = false;
        cv.notify_all();
    }

    fn wait_until_blocked(&self) {
        let (lock, cv) = &*self.state;
        let mut st = lock.lock().unwrap();
        while !st.blocked {
            st = cv.wait(st).unwrap();
        }
    }

    fn release(&self) {
        let (lock, cv) = &*self.state;
        let mut st = lock.lock().unwrap();
        st.armed = false;
        st.released = true;
        cv.notify_all();
    }
}

struct BarrierReader {
    inner: Cursor<Vec<u8>>,
    gate: ReadGate,
}

impl Read for BarrierReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let (lock, cv) = &*self.gate.state;
        let mut st = lock.lock().unwrap();
        if st.armed && !st.released {
            st.blocked = true;
            cv.notify_all();
            while st.armed && !st.released {
                st = cv.wait(st).unwrap();
            }
        }
        drop(st);
        self.inner.read(buf)
    }
}

impl Seek for BarrierReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

#[test]
fn rapid_ten_seeks_cancel_old_worker_commit_zero_stale_pcm_and_align_pulse() {
    let reference = generate_pulse_pcm_i16();
    let wav = build_wav_s16le(SAMPLE_RATE, CHANNELS as u16, &reference);
    let gate = ReadGate::default();
    let reader = BarrierReader {
        inner: Cursor::new(wav),
        gate: gate.clone(),
    };

    let sink = NullSink::with_tap_capacity(64_000);
    let limits = SessionLimits {
        target_buffer_ms: 40,
        max_buffer_ms: 80,
        ..SessionLimits::default()
    };
    let session = Session::new(limits, sink.clone()).unwrap();
    session
        .open(
            MediaInput::from_reader(reader),
            SourceHint::new().with_extension("wav"),
        )
        .unwrap();
    assert_eq!(session.wait_settled().state, PlaybackState::Ready);

    // Fill the buffer before arming the barrier. Otherwise advance_frames could
    // wait for a read that the test itself has blocked.
    session.play().unwrap();
    let target = limits.target_buffer_frames(SAMPLE_RATE, CHANNELS as u8);
    let filled = session.wait_for_buffered_frames(target);
    assert!(filled.queued_frames >= target);
    let initial_gen = filled.generation;
    gate.arm();
    let _ = session.advance_frames(filled.queued_frames).unwrap();
    gate.wait_until_blocked();

    // Clear prior events before issuing 10 rapid seeks while the old worker is pinned.
    let _ = session.poll_events();

    let targets_ms = [100i64, 900, 200, 800, 300, 700, 400, 600, 1000, 500];
    let mut request_ids = Vec::with_capacity(10);
    let mut seek_gens = Vec::with_capacity(10);
    for &ms in &targets_ms {
        let req = session.seek(at_ms(ms)).unwrap();
        let snap = session.snapshot();
        assert_eq!(snap.state, PlaybackState::Seeking);
        assert_eq!(snap.position(), Some(at_ms(ms)));
        request_ids.push(req);
        seek_gens.push(snap.generation);
    }

    // Release the pinned old generation and wait until the 10th seek settles.
    gate.release();
    let settled = session.wait_settled();
    assert_eq!(settled.state, PlaybackState::Playing);
    assert_eq!(settled.generation, seek_gens[9]);
    assert!(settled.generation.get() > initial_gen.get());
    assert!(
        settled.discarded_stale_blocks >= 1,
        "expected pinned old worker decode to be discarded at generation gate"
    );

    // Every intermediate seek generation (1..=9) must have committed 0 PCM frames to NullSink.
    for &stale_gen in &seek_gens[..9] {
        assert_eq!(
            sink.frames_for_generation(stale_gen),
            0,
            "superseded generation {stale_gen:?} committed stale PCM"
        );
    }

    // Verify exact request lifecycle: first 9 seeks Cancelled, final 10th seek Completed.
    let events = session.poll_events();
    for &req in &request_ids[..9] {
        assert!(
            events.contains(&SessionEvent::CommandFinished {
                request_id: req,
                kind: CommandKind::Seek,
                outcome: CommandOutcome::Cancelled,
            }),
            "missing Cancelled event for superseded seek {req:?}"
        );
    }
    assert!(events.contains(&SessionEvent::CommandFinished {
        request_id: request_ids[9],
        kind: CommandKind::Seek,
        outcome: CommandOutcome::Completed,
    }));

    // Render burst #2 starting at final seek target 500 ms (exact frame 24_000).
    let mut rendered = 0usize;
    while rendered < BURST_LEN {
        rendered += session.advance_frames(BURST_LEN - rendered).unwrap();
    }
    let blocks: Vec<_> = sink
        .tapped_blocks()
        .into_iter()
        .filter(|b| b.generation == seek_gens[9])
        .collect();
    assert!(!blocks.is_empty());
    assert_eq!(blocks[0].start, at_frame(24_000, SAMPLE_RATE));

    let samples = sink.tapped_samples_for_generation(seek_gens[9]);
    assert_eq!(samples.len(), BURST_LEN * CHANNELS);
    let expected = &reference[24_000 * CHANNELS..(24_000 + BURST_LEN) * CHANNELS];
    for (&got, &exp) in samples.iter().zip(expected.iter()) {
        assert_eq!((got * 32_768.0).round() as i32, i32::from(exp));
    }

    session.close().unwrap();
}

#[test]
fn pause_then_seek_keeps_paused_submits_zero_frames_and_resumes_at_target() {
    let reference = generate_pulse_pcm_i16();
    let wav = build_wav_s16le(SAMPLE_RATE, CHANNELS as u16, &reference);
    let sink = NullSink::with_tap_capacity(32_000);
    let session = Session::new(SessionLimits::default(), sink.clone()).unwrap();

    session
        .open(
            MediaInput::from_bytes(wav),
            SourceHint::new().with_extension("wav"),
        )
        .unwrap();
    assert_eq!(session.wait_settled().state, PlaybackState::Ready);

    session.play().unwrap();
    let _ = session.wait_settled();
    assert!(session.advance_frames(512).unwrap() > 0);

    // Pause, then seek twice while paused: must remain Paused and never submit frames.
    session.pause().unwrap();
    assert_eq!(session.snapshot().state, PlaybackState::Paused);
    assert_eq!(session.snapshot().clock.unwrap().state, ClockState::Paused);

    let req1 = session.seek(at_ms(1_000)).unwrap();
    let after1 = session.wait_settled();
    assert_eq!(after1.state, PlaybackState::Paused);
    assert_eq!(after1.clock.unwrap().state, ClockState::Paused);
    assert_eq!(after1.position(), Some(at_ms(1_000)));
    assert_eq!(sink.frames_for_generation(after1.generation), 0);

    let req2 = session.seek(at_ms(500)).unwrap();
    let after2 = session.wait_settled();
    assert_eq!(after2.state, PlaybackState::Paused);
    assert_eq!(after2.clock.unwrap().state, ClockState::Paused);
    assert_eq!(after2.position(), Some(at_ms(500)));
    assert_eq!(sink.frames_for_generation(after2.generation), 0);
    assert_eq!(
        session.submit_to_sink(256),
        Err(EngineError::InvalidState {
            state: PlaybackState::Paused,
            operation: "submit_to_sink",
        })
    );

    let events = session.poll_events();
    assert!(events.contains(&SessionEvent::CommandFinished {
        request_id: req1,
        kind: CommandKind::Seek,
        outcome: CommandOutcome::Completed,
    }));
    assert!(events.contains(&SessionEvent::CommandFinished {
        request_id: req2,
        kind: CommandKind::Seek,
        outcome: CommandOutcome::Completed,
    }));

    // Resume from paused seek target (500 ms = frame 24_000) and verify exact PCM.
    session.play().unwrap();
    let resumed = session.wait_settled();
    assert_eq!(resumed.state, PlaybackState::Playing);
    let mut rendered = 0usize;
    while rendered < BURST_LEN {
        rendered += session.advance_frames(BURST_LEN - rendered).unwrap();
    }
    let samples = sink.tapped_samples_for_generation(after2.generation);
    let expected = &reference[24_000 * CHANNELS..(24_000 + BURST_LEN) * CHANNELS];
    for (&got, &exp) in samples.iter().zip(expected.iter()) {
        assert_eq!((got * 32_768.0).round() as i32, i32::from(exp));
    }

    session.close().unwrap();
}

#[test]
fn lossy_mp3_cbr_vbr_and_flac_seek_trim_decoded_prefix_and_align_pulses() {
    for fixture in ["pulse.flac", "pulse.mp3", "pulse-vbr.mp3"] {
        let path = decode_fixture_path(fixture);
        let sink = NullSink::with_tap_capacity(32_000);
        let session = Session::new(SessionLimits::default(), sink.clone()).unwrap();
        session.open_path(&path).unwrap();
        let ready = session.wait_settled();
        assert_eq!(ready.state, PlaybackState::Ready, "fixture={fixture}");

        session.play().unwrap();
        let _ = session.wait_settled();

        // Seek forward to burst #2 (500 ms = 24_000), burst #3 (1000 ms = 48_000),
        // silent region (250 ms = 12_000), and back to burst #1 (100 ms = 4_800).
        let mut total_trimmed_prefix = 0u64;
        for (target_ms, expected_frame, expect_burst) in [
            (500i64, 24_000i64, true),
            (1_000, 48_000, true),
            (250, 12_000, false),
            (100, 4_800, true),
        ] {
            sink.clear_tap();
            let before_discard = session.snapshot().discarded_prefix_frames;
            session.seek(at_ms(target_ms)).unwrap();
            let settled = session.wait_settled();
            assert_eq!(settled.state, PlaybackState::Playing, "fixture={fixture}");
            let gen_id = settled.generation;

            let mut rendered = 0usize;
            while rendered < BURST_LEN {
                rendered += session.advance_frames(BURST_LEN - rendered).unwrap();
            }
            let after_discard = session.snapshot().discarded_prefix_frames;
            total_trimmed_prefix += after_discard.saturating_sub(before_discard);

            let blocks = sink.tapped_blocks();
            assert!(!blocks.is_empty(), "fixture={fixture}");
            assert_eq!(
                blocks[0].start,
                at_frame(expected_frame, SAMPLE_RATE),
                "fixture={fixture}: prefix trim must align first emitted block to target frame"
            );

            let pcm = sink.tapped_samples_for_generation(gen_id);
            let rms = window_rms(&pcm, CHANNELS, 0, BURST_LEN);
            if expect_burst {
                assert!(
                    rms > 0.10,
                    "fixture={fixture} seek({target_ms}ms): expected burst rms > 0.10, got {rms}"
                );
            } else {
                assert!(
                    rms < 0.01,
                    "fixture={fixture} seek({target_ms}ms): expected silent rms < 0.01, got {rms}"
                );
            }
        }
        assert!(
            total_trimmed_prefix > 0,
            "fixture={fixture}: expected packet/MPEG-frame seek to trim non-zero decoded prefix"
        );

        // Seek right to exact track duration (empty tail): must reach Ended without hanging
        // or fabricating PCM.
        let dur = session
            .snapshot()
            .selected_track
            .unwrap()
            .track
            .duration
            .unwrap();
        session.seek(dur).unwrap();
        let at_eof = session.wait_settled();
        assert_eq!(at_eof.state, PlaybackState::Ended, "fixture={fixture}");
        assert_eq!(sink.frames_for_generation(at_eof.generation), 0);

        session.close().unwrap();
    }
}

#[test]
fn half_open_segment_boundaries_at_48khz_cue_and_44_1khz_never_cross_right_endpoint() {
    // Part A: 48 kHz WAV with exact 75 Hz CUE timebase segment [75/75, 77/75) => [48_000, 49_280).
    let reference = generate_pulse_pcm_i16();
    let wav_48k = build_wav_s16le(SAMPLE_RATE, CHANNELS as u16, &reference);
    let sink = NullSink::with_tap_capacity(16_000);
    let session = Session::new(SessionLimits::default(), sink.clone()).unwrap();
    session
        .open(
            MediaInput::from_bytes(wav_48k),
            SourceHint::new().with_extension("wav"),
        )
        .unwrap();
    let ready = session.wait_settled();
    let track = ready.selected_track.unwrap().track;

    let cue_base = TimeBase::from_rate(75).unwrap();
    let seg_start = MediaTime::new(75, cue_base).unwrap();
    let seg_end = MediaTime::new(77, cue_base).unwrap();
    let seg = Segment::new(SegmentId::new(1).unwrap(), track, seg_start, seg_end).unwrap();

    // Wrong-track segment must be rejected without changing state.
    let foreign_track = Track {
        source: SourceId::new(999).unwrap(),
        id: TrackId::new(1).unwrap(),
        duration: track.duration,
    };
    let foreign_seg = Segment::new(
        SegmentId::new(2).unwrap(),
        foreign_track,
        seg_start,
        seg_end,
    )
    .unwrap();
    assert_eq!(
        session.set_segment(Some(foreign_seg)),
        Err(EngineError::WrongTrack)
    );

    session.set_segment(Some(seg)).unwrap();
    let anchored = session.wait_settled();
    assert_eq!(anchored.state, PlaybackState::Paused);
    assert_eq!(anchored.segment, Some(seg));

    // Seeking outside the active segment must fail with OutOfBounds.
    assert_eq!(session.seek(at_ms(500)), Err(EngineError::OutOfBounds));
    assert_eq!(session.seek(at_ms(1_200)), Err(EngineError::OutOfBounds));

    session.play().unwrap();
    let _ = session.wait_settled();
    let seg_gen = session.snapshot().generation;
    drain_to_end(&session, 256);

    assert_eq!(session.snapshot().state, PlaybackState::Ended);
    assert_eq!(sink.frames_for_generation(seg_gen), 1_280);

    // Every emitted frame k must satisfy seg.contains(k / 48_000) and never reach frame 49_280.
    let blocks: Vec<_> = sink
        .tapped_blocks()
        .into_iter()
        .filter(|b| b.generation == seg_gen)
        .collect();
    let mut cursor_frame = 48_000i64;
    for block in &blocks {
        let start_f = block
            .start
            .to_frames(SAMPLE_RATE, Rounding::Floor)
            .unwrap()
            .get();
        assert_eq!(start_f, cursor_frame);
        for offset in 0..block.frames {
            let f_time = at_frame(start_f + offset as i64, SAMPLE_RATE);
            assert!(
                seg.contains(f_time),
                "emitted frame outside half-open segment"
            );
        }
        cursor_frame += block.frames as i64;
    }
    assert_eq!(cursor_frame, 49_280);
    assert!(!seg.contains(at_frame(49_280, SAMPLE_RATE)));

    let rendered_pcm = sink.tapped_samples_for_generation(seg_gen);
    let expected = &reference[48_000 * CHANNELS..49_280 * CHANNELS];
    for (&got, &exp) in rendered_pcm.iter().zip(expected.iter()) {
        assert_eq!((got * 32_768.0).round() as i32, i32::from(exp));
    }

    // Clearing the segment restores playback to the full track duration.
    session.set_segment(None).unwrap();
    let cleared = session.wait_settled();
    assert_eq!(cleared.segment, None);
    session.seek(at_frame(59_000, SAMPLE_RATE)).unwrap();
    let _ = session.wait_settled();
    session.play().unwrap();
    let _ = session.wait_settled();
    let tail_gen = session.snapshot().generation;
    drain_to_end(&session, 256);
    assert_eq!(sink.frames_for_generation(tail_gen), 1_000);
    session.close().unwrap();

    // Part B: 44.1 kHz with non-integer millisecond endpoints [1 ms, 11 ms) => [45, 486) (441 frames).
    let rate_44k = 44_100u32;
    let total_44k = 2_000usize;
    let mut ramp = Vec::with_capacity(total_44k * CHANNELS);
    for frame in 0..total_44k {
        let v =
            ((frame as i32) * 10 - 10_000).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        ramp.push(v);
        ramp.push(-v);
    }
    let wav_44k = build_wav_s16le(rate_44k, CHANNELS as u16, &ramp);
    let sink44 = NullSink::with_tap_capacity(4_000);
    let session44 = Session::new(SessionLimits::default(), sink44.clone()).unwrap();
    session44
        .open(
            MediaInput::from_bytes(wav_44k),
            SourceHint::new().with_extension("wav"),
        )
        .unwrap();
    let track44 = session44.wait_settled().selected_track.unwrap().track;
    let seg44 = Segment::new(SegmentId::new(3).unwrap(), track44, at_ms(1), at_ms(11)).unwrap();

    session44.set_segment(Some(seg44)).unwrap();
    let _ = session44.wait_settled();
    session44.play().unwrap();
    let _ = session44.wait_settled();
    let gen44 = session44.snapshot().generation;
    drain_to_end(&session44, 128);

    // Ceil(1ms * 44100) = 45; Ceil(11ms * 44100) = 486; exact 441 frames in [45, 486).
    assert_eq!(sink44.frames_for_generation(gen44), 441);
    let blocks44 = sink44.tapped_blocks();
    assert_eq!(blocks44[0].start, at_frame(45, rate_44k));
    let mut f_idx = 45i64;
    for b in &blocks44 {
        for offset in 0..b.frames {
            assert!(seg44.contains(at_frame(f_idx + offset as i64, rate_44k)));
        }
        f_idx += b.frames as i64;
    }
    assert_eq!(f_idx, 486);
    assert!(!seg44.contains(at_frame(486, rate_44k)));
    session44.close().unwrap();
}

#[test]
fn natural_eof_drains_all_queued_and_submitted_pcm_before_entering_ended() {
    let total_frames = 3_000usize;
    let samples = vec![4_096i16; total_frames * CHANNELS];
    let wav = build_wav_s16le(SAMPLE_RATE, CHANNELS as u16, &samples);
    let sink = NullSink::new();
    let session = Session::new(SessionLimits::default(), sink.clone()).unwrap();

    session
        .open(
            MediaInput::from_bytes(wav),
            SourceHint::new().with_extension("wav"),
        )
        .unwrap();
    assert_eq!(session.wait_settled().state, PlaybackState::Ready);

    session.play().unwrap();
    let _ = session.wait_settled();
    // Wait until the decode worker has buffered all 3_000 frames (and reached decoder EOF).
    let buffered = session.wait_for_buffered_frames(total_frames);
    assert_eq!(buffered.queued_frames, total_frames);
    assert_eq!(
        buffered.state,
        PlaybackState::Playing,
        "must remain Playing while queued PCM has not drained"
    );

    let key = buffered.clock.unwrap().key;
    let rate_base = TimeBase::from_rate(SAMPLE_RATE).unwrap();

    // Submit first half (1_500 frames) and present it -> still Playing.
    assert_eq!(session.submit_to_sink(1_500).unwrap(), 1_500);
    assert_eq!(session.snapshot().state, PlaybackState::Playing);
    session
        .report_presented(key, 1_500, rate_base, Confidence::Exact)
        .unwrap();
    assert_eq!(session.snapshot().state, PlaybackState::Playing);

    // Submit remaining 1_500 frames: PCM queue is now empty and decoder is at EOF,
    // but presentation has not reached 3_000 yet -> MUST STILL BE Playing!
    assert_eq!(session.submit_to_sink(1_500).unwrap(), 1_500);
    let drained_queue = session.snapshot();
    assert_eq!(drained_queue.queued_frames, 0);
    assert_eq!(drained_queue.state, PlaybackState::Playing);

    // Partial presentation (2_500 < 3_000) -> still Playing.
    session
        .report_presented(key, 2_500, rate_base, Confidence::Exact)
        .unwrap();
    assert_eq!(session.snapshot().state, PlaybackState::Playing);

    // Final presentation catches up to exact EOF (3_000) -> transitions Playing -> Ended.
    session
        .report_presented(key, 3_000, rate_base, Confidence::Exact)
        .unwrap();
    let ended = session.snapshot();
    assert_eq!(ended.state, PlaybackState::Ended);
    assert_eq!(ended.clock.unwrap().state, ClockState::Paused);
    assert_eq!(ended.position(), Some(at_frame(3_000, SAMPLE_RATE)));
    assert_eq!(sink.stats().total_rendered_frames, 3_000);

    let events = session.poll_events();
    assert!(events.contains(&SessionEvent::EndOfStream {
        generation: key.generation,
        position: at_frame(3_000, SAMPLE_RATE),
    }));

    session.close().unwrap();
}

#[test]
fn unknown_duration_finishes_when_decoder_eof_follows_the_final_block() {
    let mut flac = std::fs::read(decode_fixture_path("pulse.flac")).unwrap();
    // Zero the 36-bit STREAMINFO total sample count (unknown), preserving
    // the sample format and the checksum of the original synthetic signal.
    flac[21] &= 0xf0;
    flac[22..26].fill(0);
    let limits = SessionLimits {
        target_buffer_ms: 125,
        ..SessionLimits::default()
    };
    let session = Session::new(limits, NullSink::new()).unwrap();
    session
        .open(MediaInput::from_bytes(flac), SourceHint::new())
        .unwrap();
    let ready = session.wait_settled();
    assert_eq!(ready.selected_track.unwrap().track.duration, None);
    session.play().unwrap();
    // The final block fills the queue exactly. Only after it is submitted
    // can the worker read again and discover EOF.
    for _ in 0..10 {
        assert_eq!(session.wait_for_buffered_frames(6_000).queued_frames, 6_000);
        assert_eq!(session.advance_frames(6_000).unwrap(), 6_000);
    }
    let ended = session.wait_for_buffered_frames(1);
    assert_eq!(ended.state, PlaybackState::Ended);
    assert_eq!(
        ended.position(),
        Some(at_frame(TOTAL_FRAMES as i64, SAMPLE_RATE))
    );
    assert_eq!(
        session
            .poll_events()
            .iter()
            .filter(|event| matches!(event, SessionEvent::EndOfStream { .. }))
            .count(),
        1
    );
    session.close().unwrap();
}

#[test]
fn stale_generation_and_wrong_track_callbacks_are_rejected_without_corrupting_state() {
    let reference = generate_pulse_pcm_i16();
    let wav = build_wav_s16le(SAMPLE_RATE, CHANNELS as u16, &reference);
    let session = Session::new(SessionLimits::default(), NullSink::new()).unwrap();

    session
        .open(
            MediaInput::from_bytes(wav),
            SourceHint::new().with_extension("wav"),
        )
        .unwrap();
    assert_eq!(session.wait_settled().state, PlaybackState::Ready);
    session.play().unwrap();
    let _ = session.wait_settled();
    let _ = session.wait_for_buffered_frames(512);
    assert_eq!(session.submit_to_sink(512).unwrap(), 512);
    let old_key = session.snapshot().clock.unwrap().key;

    // Seek to 500 ms (bumps generation), submit 512 frames and confirm presentation.
    session.seek(at_ms(500)).unwrap();
    let after_seek = session.wait_settled();
    let _ = session.wait_for_buffered_frames(512);
    assert_eq!(session.submit_to_sink(512).unwrap(), 512);
    let cur_key = session.snapshot().clock.unwrap().key;
    assert_ne!(old_key.generation, cur_key.generation);

    let rate_base = TimeBase::from_rate(SAMPLE_RATE).unwrap();
    session
        .report_presented(cur_key, 24_512, rate_base, Confidence::Exact)
        .unwrap();

    // 1. Stale generation report rejected.
    assert_eq!(
        session.report_presented(old_key, 512, rate_base, Confidence::Exact),
        Err(EngineError::Timeline(TimelineError::StaleGeneration))
    );

    // 2. Wrong track report rejected.
    let wrong_key = ClockKey {
        track: Track {
            source: SourceId::new(888).unwrap(),
            id: TrackId::new(1).unwrap(),
            duration: cur_key.track.duration,
        },
        generation: cur_key.generation,
    };
    assert_eq!(
        session.report_presented(wrong_key, 24_512, rate_base, Confidence::Exact),
        Err(EngineError::Timeline(TimelineError::WrongTrack))
    );

    // 3. Frozen (Paused) clock report rejected.
    session.pause().unwrap();
    assert_eq!(
        session.report_presented(cur_key, 24_512, rate_base, Confidence::Exact),
        Err(EngineError::Timeline(TimelineError::Frozen))
    );

    let snap = session.snapshot();
    assert_eq!(snap.state, PlaybackState::Paused);
    assert_eq!(snap.generation, after_seek.generation);
    assert_eq!(snap.position(), Some(at_frame(24_512, SAMPLE_RATE)));
    assert_eq!(snap.rejected_stale_reports, 2);

    session.close().unwrap();
}

#[test]
fn missing_and_corrupt_sources_fail_cleanly_and_recover_on_replacement() {
    let session = Session::new(SessionLimits::default(), NullSink::new()).unwrap();

    // 1. Missing local file path.
    let missing_req = session
        .open_path("/nonexistent/mediafacet-m05-missing-audio-fixture.wav")
        .unwrap();
    let failed_missing = session.wait_settled();
    assert_eq!(failed_missing.state, PlaybackState::Failed);
    assert_eq!(
        failed_missing.last_error,
        Some(EngineError::Io(io::ErrorKind::NotFound))
    );
    let missing_events = session.poll_events();
    assert!(missing_events.contains(&SessionEvent::CommandFinished {
        request_id: missing_req,
        kind: CommandKind::Open,
        outcome: CommandOutcome::Failed(EngineError::Io(io::ErrorKind::NotFound)),
    }));

    // 2. Corrupt/truncated bytes.
    let corrupt_req = session
        .open(
            MediaInput::from_bytes(b"RIFF\x20\x00\x00\x00WAVEfmt \x04\x00\x00\x00bad!".to_vec()),
            SourceHint::new().with_extension("wav"),
        )
        .unwrap();
    let failed_corrupt = session.wait_settled();
    assert_eq!(failed_corrupt.state, PlaybackState::Failed);
    assert!(matches!(
        failed_corrupt.last_error,
        Some(EngineError::Decode(_))
    ));
    let corrupt_events = session.poll_events();
    assert!(corrupt_events.iter().any(|e| matches!(
        e,
        SessionEvent::CommandFinished {
            request_id,
            kind: CommandKind::Open,
            outcome: CommandOutcome::Failed(EngineError::Decode(_)),
        } if *request_id == corrupt_req
    )));

    // 3. Replace with valid WAV on the same session: recovers to Ready and drains to Ended.
    let valid_wav = build_wav_s16le(
        SAMPLE_RATE,
        CHANNELS as u16,
        &vec![2_048i16; 2_048 * CHANNELS],
    );
    let ok_req = session
        .open(
            MediaInput::from_bytes(valid_wav),
            SourceHint::new().with_extension("wav"),
        )
        .unwrap();
    let ready = session.wait_settled();
    assert_eq!(ready.state, PlaybackState::Ready);
    assert_eq!(ready.last_error, None);
    let ok_events = session.poll_events();
    assert!(ok_events.contains(&SessionEvent::CommandFinished {
        request_id: ok_req,
        kind: CommandKind::Open,
        outcome: CommandOutcome::Completed,
    }));

    session.play().unwrap();
    let _ = session.wait_settled();
    drain_to_end(&session, 512);
    assert_eq!(session.snapshot().state, PlaybackState::Ended);

    session.close().unwrap();
}

#[test]
fn stop_and_close_join_worker_and_reject_post_close_commands() {
    let wav = build_wav_s16le(
        SAMPLE_RATE,
        CHANNELS as u16,
        &vec![1_024i16; 8_000 * CHANNELS],
    );
    let session = Session::new(SessionLimits::default(), NullSink::new()).unwrap();
    assert!(!session.snapshot().worker_alive);

    session
        .open(
            MediaInput::from_bytes(wav.clone()),
            SourceHint::new().with_extension("wav"),
        )
        .unwrap();
    let ready = session.wait_settled();
    assert_eq!(ready.state, PlaybackState::Ready);
    assert!(ready.worker_alive);

    session.play().unwrap();
    let _ = session.wait_settled();
    assert!(session.advance_frames(512).unwrap() > 0);

    // Stop explicitly joins worker thread and clears active source/clock/queue.
    session.stop().unwrap();
    let stopped = session.snapshot();
    assert_eq!(stopped.state, PlaybackState::Idle);
    assert!(!stopped.worker_alive);
    assert_eq!(stopped.queued_frames, 0);
    assert!(stopped.clock.is_none());
    assert!(stopped.format.is_none());

    // Re-opening after stop spawns a fresh worker cleanly.
    session
        .open(
            MediaInput::from_bytes(wav),
            SourceHint::new().with_extension("wav"),
        )
        .unwrap();
    let reopened = session.wait_settled();
    assert_eq!(reopened.state, PlaybackState::Ready);
    assert!(reopened.worker_alive);

    // Close permanently joins worker and rejects all further commands with Closed.
    session.close().unwrap();
    let closed = session.snapshot();
    assert_eq!(closed.state, PlaybackState::Closed);
    assert!(!closed.worker_alive);

    assert_eq!(
        session.open(MediaInput::from_bytes(Vec::new()), SourceHint::new()),
        Err(EngineError::Closed)
    );
    assert_eq!(session.play(), Err(EngineError::Closed));
    assert_eq!(session.pause(), Err(EngineError::Closed));
    assert_eq!(session.seek(at_ms(0)), Err(EngineError::Closed));
    assert_eq!(session.set_segment(None), Err(EngineError::Closed));
    assert_eq!(session.set_volume(0.5), Err(EngineError::Closed));
    assert_eq!(session.stop(), Err(EngineError::Closed));
    assert_eq!(session.close(), Err(EngineError::Closed));
    assert_eq!(session.submit_to_sink(16), Err(EngineError::Closed));
}

#[test]
fn volume_control_scales_pcm_deterministically_and_rejects_invalid_floats() {
    let reference = generate_pulse_pcm_i16();
    let wav = build_wav_s16le(SAMPLE_RATE, CHANNELS as u16, &reference);
    let sink = NullSink::with_tap_capacity(32_000);
    let session = Session::new(SessionLimits::default(), sink.clone()).unwrap();

    // Verify capability contract and headless non-audible declaration.
    assert_eq!(
        query_engine_capability(EngineCapability::AudibleAudioOutput),
        CapabilityState::Degraded {
            reason: CapabilityReason::HeadlessNullSinkOnly,
            fallback: "NullSink deterministic headless rendering (audible_output = false)",
        }
    );
    let init_snap = session.snapshot();
    assert_eq!(init_snap.output_mode, OutputMode::HeadlessNullSink);
    assert!(!init_snap.audible_output);

    // Invalid floats must fail with stable InvalidVolume without altering current gain.
    for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.0001, 1.0001] {
        assert_eq!(session.set_volume(invalid), Err(EngineError::InvalidVolume));
        assert_eq!(session.snapshot().volume, 1.0);
    }

    // Negative zero normalizes to +0.0.
    session.set_volume(-0.0).unwrap();
    let v_zero = session.snapshot().volume;
    assert_eq!(v_zero, 0.0);
    assert!(v_zero.is_sign_positive());

    session
        .open(
            MediaInput::from_bytes(wav),
            SourceHint::new().with_extension("wav"),
        )
        .unwrap();
    assert_eq!(session.wait_settled().state, PlaybackState::Ready);

    // Capture exact burst #2 [24_000..25_200) at volumes 1.0, 0.5, and 0.0.
    let mut captures: Vec<Vec<f32>> = Vec::new();
    for vol in [1.0f32, 0.5, 0.0] {
        sink.clear_tap();
        session.set_volume(vol).unwrap();
        session.seek(at_ms(500)).unwrap();
        let _ = session.wait_settled();
        session.play().unwrap();
        let playing = session.wait_settled();
        let gen_id = playing.generation;
        let mut rendered = 0usize;
        while rendered < BURST_LEN {
            rendered += session.advance_frames(BURST_LEN - rendered).unwrap();
        }
        session.pause().unwrap();
        captures.push(sink.tapped_samples_for_generation(gen_id));
    }

    let full = &captures[0];
    let half = &captures[1];
    let mute = &captures[2];
    assert_eq!(full.len(), BURST_LEN * CHANNELS);
    assert_eq!(half.len(), full.len());
    assert_eq!(mute.len(), full.len());
    assert!(
        window_rms(full, CHANNELS, 0, BURST_LEN) > 0.15,
        "reference burst must be non-silent"
    );

    for i in 0..full.len() {
        assert_eq!(
            half[i],
            full[i] * 0.5,
            "sample {i}: exact 0.5 gain mismatch"
        );
        assert_eq!(mute[i], 0.0, "sample {i}: mute gain must emit exact zero");
        assert!(
            mute[i].is_sign_positive(),
            "sample {i}: mute zero must not be negative zero"
        );
    }

    session.close().unwrap();
}

#[test]
fn bounded_event_queue_coalesces_progress_and_never_drops_terminal_events() {
    // 1. Direct BoundedEventQueue invariants.
    assert_eq!(
        BoundedEventQueue::new(0).unwrap_err(),
        EngineError::InvalidLimits
    );
    assert_eq!(
        BoundedEventQueue::new(HARD_MAX_EVENT_QUEUE + 1).unwrap_err(),
        EngineError::InvalidLimits
    );

    let mut q = BoundedEventQueue::new(4).unwrap();
    let gen1 = mediafacet_core::segment::Generation::new(1).unwrap();
    for step in 0..100i64 {
        q.push(SessionEvent::Progress {
            generation: gen1,
            position: at_ms(step),
            buffered_frames: 128,
        })
        .unwrap();
    }
    assert_eq!(q.len(), 1);
    assert_eq!(q.coalesced_progress_count(), 99);

    for id in 1..=3u64 {
        q.push(SessionEvent::CommandFinished {
            request_id: RequestId::new(id).unwrap(),
            kind: CommandKind::SetVolume,
            outcome: CommandOutcome::Completed,
        })
        .unwrap();
    }
    assert_eq!(q.len(), 4);

    // Pushing a 4th terminal event evicts the coalesceable Progress event.
    q.push(SessionEvent::CommandFinished {
        request_id: RequestId::new(4).unwrap(),
        kind: CommandKind::SetVolume,
        outcome: CommandOutcome::Completed,
    })
    .unwrap();
    assert_eq!(q.len(), 4);
    assert_eq!(q.terminal_count(), 4);
    assert_eq!(q.coalesced_progress_count(), 100);

    // Pushing a 5th terminal event MUST fail explicitly rather than silently dropping any event.
    assert_eq!(
        q.push(SessionEvent::CommandFinished {
            request_id: RequestId::new(5).unwrap(),
            kind: CommandKind::SetVolume,
            outcome: CommandOutcome::Completed,
        }),
        Err(EngineError::EventQueueFull { capacity: 4 })
    );
    let drained = q.drain_all();
    assert_eq!(drained.len(), 4);
    for (idx, ev) in drained.iter().enumerate() {
        assert_eq!(
            *ev,
            SessionEvent::CommandFinished {
                request_id: RequestId::new((idx + 1) as u64).unwrap(),
                kind: CommandKind::SetVolume,
                outcome: CommandOutcome::Completed,
            }
        );
    }

    // 2. Session backpressure under small max_event_queue without silent terminal loss.
    let limits = SessionLimits {
        max_event_queue: 3,
        ..SessionLimits::default()
    };
    let session = Session::new(limits, NullSink::new()).unwrap();
    let r1 = session.set_volume(0.8).unwrap();
    let r2 = session.set_volume(0.6).unwrap();
    let r3 = session.set_volume(0.4).unwrap();
    assert_eq!(
        session.set_volume(0.2),
        Err(EngineError::EventQueueFull { capacity: 3 })
    );

    let polled = session.poll_events();
    assert_eq!(polled.len(), 3);
    assert_eq!(
        polled,
        vec![
            SessionEvent::CommandFinished {
                request_id: r1,
                kind: CommandKind::SetVolume,
                outcome: CommandOutcome::Completed,
            },
            SessionEvent::CommandFinished {
                request_id: r2,
                kind: CommandKind::SetVolume,
                outcome: CommandOutcome::Completed,
            },
            SessionEvent::CommandFinished {
                request_id: r3,
                kind: CommandKind::SetVolume,
                outcome: CommandOutcome::Completed,
            },
        ]
    );

    // After polling, subsequent commands succeed cleanly.
    session.set_volume(0.2).unwrap();
    session.close().unwrap();
}

#[test]
fn pending_open_retains_its_failure_events_even_under_backpressure() {
    let limits = SessionLimits {
        max_event_queue: 4,
        ..SessionLimits::default()
    };
    let session = Session::new(limits, NullSink::new()).unwrap();
    let gate = ReadGate::default();
    let reader = BarrierReader {
        inner: Cursor::new(vec![0; 128]),
        gate: gate.clone(),
    };
    gate.arm();
    let request = session
        .open(MediaInput::from_reader(reader), SourceHint::new())
        .unwrap();
    gate.wait_until_blocked();
    // Opening, Error, Failed and CommandFinished need all four slots.
    let volume = session.set_volume(0.25);
    gate.release();
    let failed = session.wait_settled();
    assert_eq!(volume, Err(EngineError::EventQueueFull { capacity: 4 }));
    assert_eq!(failed.volume, 1.0);
    assert_eq!(failed.state, PlaybackState::Failed);
    let events = session.poll_events();
    assert_eq!(events.len(), 4);
    assert_eq!(
        events.last(),
        Some(&SessionEvent::CommandFinished {
            request_id: request,
            kind: CommandKind::Open,
            outcome: CommandOutcome::Failed(failed.last_error.unwrap()),
        })
    );
    session.close().unwrap();
}

#[test]
fn full_queue_rejects_close_before_mutating_the_session() {
    let limits = SessionLimits {
        max_event_queue: 4,
        ..SessionLimits::default()
    };
    let session = Session::new(limits, NullSink::new()).unwrap();
    session
        .open_path(decode_fixture_path("pulse.flac"))
        .unwrap();
    let ready = session.wait_settled();
    assert_eq!(ready.state, PlaybackState::Ready);
    assert_eq!(
        session.close(),
        Err(EngineError::EventQueueFull { capacity: 4 })
    );
    assert_eq!(session.snapshot(), ready);
    assert_eq!(session.poll_events_up_to(1).len(), 1);
    let close = session.close().unwrap();
    assert!(!session.snapshot().worker_alive);
    assert_eq!(
        session.poll_events().last(),
        Some(&SessionEvent::CommandFinished {
            request_id: close,
            kind: CommandKind::Close,
            outcome: CommandOutcome::Completed,
        })
    );
}

#[test]
fn bounded_pcm_buffer_enforces_hard_ceilings_and_lossless_backpressure() {
    // Reject limits above hard M05 ceilings (500 ms / 4 MiB / 256 events).
    assert_eq!(
        SessionLimits {
            max_buffer_ms: HARD_MAX_BUFFER_MS + 1,
            ..SessionLimits::default()
        }
        .validate(),
        Err(EngineError::InvalidLimits)
    );
    assert_eq!(
        SessionLimits {
            max_buffer_bytes: HARD_MAX_BUFFER_BYTES + 1,
            ..SessionLimits::default()
        }
        .validate(),
        Err(EngineError::InvalidLimits)
    );
    assert_eq!(
        SessionLimits {
            max_event_queue: HARD_MAX_EVENT_QUEUE + 1,
            ..SessionLimits::default()
        }
        .validate(),
        Err(EngineError::InvalidLimits)
    );
    assert_eq!(
        SessionLimits {
            target_buffer_ms: 300,
            max_buffer_ms: 200,
            ..SessionLimits::default()
        }
        .validate(),
        Err(EngineError::InvalidLimits)
    );

    // Small byte cap (8_192 bytes = 1_024 stereo f32 frames) across a full 60_000-frame stream.
    let reference = generate_pulse_pcm_i16();
    let wav = build_wav_s16le(SAMPLE_RATE, CHANNELS as u16, &reference);
    let limits = SessionLimits {
        target_buffer_ms: 30,
        max_buffer_ms: 40,
        max_buffer_bytes: 8_192,
        ..SessionLimits::default()
    };
    let sink = NullSink::new();
    let session = Session::new(limits, sink.clone()).unwrap();
    session
        .open(
            MediaInput::from_bytes(wav),
            SourceHint::new().with_extension("wav"),
        )
        .unwrap();
    assert_eq!(session.wait_settled().state, PlaybackState::Ready);

    session.play().unwrap();
    let _ = session.wait_settled();
    let filled = session.wait_for_buffered_frames(1_024);
    assert_eq!(filled.queued_frames, 1_024);
    assert!(filled.queued_bytes <= 8_192);

    drain_to_end(&session, 256);
    let ended = session.snapshot();
    assert_eq!(ended.state, PlaybackState::Ended);
    assert!(ended.peak_queued_frames <= 1_024);
    assert!(ended.peak_queued_bytes <= 8_192);
    assert_eq!(sink.stats().total_rendered_frames, TOTAL_FRAMES as u64);

    session.close().unwrap();
}

#[test]
fn recoverable_sink_disconnect_preserves_buffered_pcm_and_resumes_losslessly() {
    let total_frames = 10_000usize;
    let mut reference = Vec::with_capacity(total_frames * CHANNELS);
    for frame in 0..total_frames {
        let v =
            ((frame as i32 * 3) - 15_000).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        reference.push(v);
        reference.push(!v);
    }
    let wav = build_wav_s16le(SAMPLE_RATE, CHANNELS as u16, &reference);
    let sink = NullSink::with_tap_capacity(total_frames + 1_024);
    let session = Session::new(SessionLimits::default(), sink.clone()).unwrap();

    session
        .open(
            MediaInput::from_bytes(wav),
            SourceHint::new().with_extension("wav"),
        )
        .unwrap();
    assert_eq!(session.wait_settled().state, PlaybackState::Ready);
    session.play().unwrap();
    // Playing only guarantees that the first block is ready. Make sure the
    // disconnected write has PCM to submit even if the worker is descheduled.
    let buffered = session.wait_for_buffered_frames(total_frames);
    assert_eq!(buffered.queued_frames, 9_600); // Default 200 ms at 48 kHz.
    let active_gen = buffered.generation;
    assert_eq!(session.advance_frames(1_024).unwrap(), 1_024);
    let before = session.snapshot();
    sink.set_connected(false);

    // Next submission detects disconnect without losing queued frames.
    assert_eq!(
        session.submit_to_sink(1_024),
        Err(EngineError::SinkDisconnected)
    );
    let interrupted = session.snapshot();
    assert_eq!(interrupted.state, PlaybackState::Interrupted);
    assert_eq!(interrupted.clock.unwrap().state, ClockState::Underrun);
    assert!(!interrupted.sink_connected);
    assert!(interrupted.queued_frames >= before.queued_frames);
    assert_eq!(interrupted.position(), before.position());
    assert_eq!(sink.frames_for_generation(active_gen), 1_024);

    // Recovery fails while sink remains disconnected.
    assert_eq!(session.recover_sink(), Err(EngineError::SinkDisconnected));
    assert_eq!(session.snapshot().state, PlaybackState::Interrupted);

    // Reconnect and recover: playback resumes losslessly to exact frame 10_000.
    sink.set_connected(true);
    session.recover_sink().unwrap();
    let recovered = session.wait_settled();
    assert_eq!(recovered.state, PlaybackState::Playing);
    assert!(recovered.sink_connected);

    drain_to_end(&session, 512);
    assert_eq!(session.snapshot().state, PlaybackState::Ended);
    assert_eq!(sink.frames_for_generation(active_gen), total_frames as u64);

    let rendered = sink.tapped_samples_for_generation(active_gen);
    assert_eq!(rendered.len(), reference.len());
    for (&got, &exp) in rendered.iter().zip(reference.iter()) {
        assert_eq!((got * 32_768.0).round() as i32, i32::from(exp));
    }

    session.close().unwrap();
}

#[cfg(feature = "aac")]
#[test]
fn optional_aac_feature_opens_and_simulates_m4a_headlessly() {
    let path = decode_fixture_path("pulse.m4a");
    let sink = NullSink::new();
    let session = Session::new(SessionLimits::default(), sink.clone()).unwrap();
    session.open_path(&path).unwrap();
    let ready = session.wait_settled();
    assert_eq!(ready.state, PlaybackState::Ready);
    assert!(!ready.audible_output);

    session.play().unwrap();
    let _ = session.wait_settled();
    drain_to_end(&session, 1_024);
    assert_eq!(session.snapshot().state, PlaybackState::Ended);
    assert!(sink.stats().total_rendered_frames > 0);
    session.close().unwrap();
}
