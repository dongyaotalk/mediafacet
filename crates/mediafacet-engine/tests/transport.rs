//! Synthetic sources and the public callback contract. No physical devices.
use mediafacet_core::{
    TimelineError,
    segment::{Generation, Segment, SegmentId},
    time::{FrameCount, MediaTime},
};
use mediafacet_decode::{DecodeError, SourceHint};
use mediafacet_engine::{
    EngineError, MediaInput, OutputMode, PlaybackState, Session, SessionEvent, SessionLimits,
    transport::{
        MAX_CALLBACK_FRAMES, OutputFormat, Producer, RenderReport, RenderState, Renderer, channel,
    },
};
use std::{
    collections::VecDeque,
    io::{self, Cursor, Read, Seek, SeekFrom},
    sync::mpsc,
    thread,
    time::Duration,
};

const RATE: u32 = 48_000;
const STALE: EngineError = EngineError::Timeline(TimelineError::StaleGeneration);
fn ticket(n: u64) -> Generation {
    Generation::new(n).unwrap()
}
fn at(frame: i64) -> MediaTime {
    FrameCount::new(frame).unwrap().at_rate(RATE).unwrap()
}
fn format(rate: u32, channels: u8, period: usize) -> OutputFormat {
    OutputFormat {
        sample_rate: rate,
        channels,
        max_callback_frames: period,
    }
}
fn small() -> (Producer, Renderer) {
    // 8-frame low-latency target and 16-frame physical ring.
    let limits = SessionLimits {
        target_buffer_ms: 1,
        max_buffer_ms: 2,
        ..SessionLimits::default()
    };
    let (mut tx, rx) = channel(format(8_000, 1, 32), limits, ticket(1)).unwrap();
    tx.set_running(true);
    (tx, rx)
}
fn pull(rx: &mut Renderer, dst: &mut [f32]) -> RenderReport {
    let buffer = rx.buffer(dst).unwrap();
    rx.render(buffer)
}

#[test]
fn geometry_rejects_unsupported_formats_and_limits() {
    for fmt in [
        format(7_999, 1, 64),
        format(96_001, 1, 64),
        format(RATE, 0, 64),
        format(RATE, 3, 64),
        format(RATE, 2, 0),
        format(RATE, 2, usize::MAX),
    ] {
        assert!(matches!(
            channel(fmt, SessionLimits::default(), ticket(1)),
            Err(EngineError::InvalidLimits)
        ));
    }
    for limits in [
        SessionLimits {
            target_buffer_ms: 0,
            ..SessionLimits::default()
        },
        SessionLimits {
            max_buffer_ms: 501,
            ..SessionLimits::default()
        },
        SessionLimits {
            max_buffer_bytes: 4_194_305,
            ..SessionLimits::default()
        },
    ] {
        assert!(matches!(
            channel(format(RATE, 2, 128), limits, ticket(1)),
            Err(EngineError::InvalidLimits)
        ));
    }
    let limits = SessionLimits {
        max_buffer_bytes: 1024,
        ..SessionLimits::default()
    };
    let (mut tx, mut rx) = channel(format(RATE, 2, 128), limits, ticket(1)).unwrap();
    assert_eq!(tx.geometry().capacity, 128);
    assert_eq!(tx.geometry().prefill, 128);
    assert_eq!(
        tx.push(ticket(1), &[1.0]),
        Err(EngineError::OutputFormatMismatch)
    );
    assert_eq!(tx.push(ticket(1), &[]), Ok(0));
    assert_eq!(pull(&mut rx, &mut []).media_frames, 0);
    for n in [1, 3, 258, 2 * MAX_CALLBACK_FRAMES] {
        let mut out = vec![f32::NAN; n];
        assert_eq!(pull(&mut rx, &mut out).state, RenderState::InvalidRequest);
        assert!(out.iter().all(|&v| v == 0.0));
    }
    let mut out = vec![f32::NAN; 2 * MAX_CALLBACK_FRAMES + 1];
    assert!(rx.buffer(&mut out).is_err());
    assert!(out.iter().all(|&v| v == 0.0));
    assert_eq!(tx.stats().invalid_requests, 5);
    assert_eq!(tx.stats().submitted, 0);
}

#[test]
fn prefill_low_water_refill_shortfall_and_final_tail() {
    let (mut tx, mut rx) = small();
    let g = ticket(1);
    let mut out = [-1.0; 12];
    assert_eq!(pull(&mut rx, &mut out).state, RenderState::Priming);
    assert_eq!(out, [0.0; 12]);
    tx.push(g, &[1.0; 7]).unwrap();
    assert_eq!(pull(&mut rx, &mut out).state, RenderState::Priming);
    assert_eq!(tx.stats().queued_frames, 7);
    tx.push(g, &[2.0; 3]).unwrap();
    let first = pull(&mut rx, &mut out[..9]);
    assert_eq!(first.media_frames, 9);
    assert_eq!(out[..9], [1., 1., 1., 1., 1., 1., 1., 2., 2.]);
    assert!(tx.stats().priming);
    tx.confirm_presented(g, 9).unwrap();
    assert_eq!(pull(&mut rx, &mut out[..1]).state, RenderState::Priming);
    assert_eq!(tx.stats().presented, 9);
    tx.push(g, &[3.0; 7]).unwrap();
    let short = pull(&mut rx, &mut out);
    assert_eq!(
        (short.state, short.media_frames, short.silence_frames),
        (RenderState::Underrun, 8, 4)
    );
    assert_eq!(out, [2., 3., 3., 3., 3., 3., 3., 3., 0., 0., 0., 0.]);
    assert_eq!(tx.stats().underruns, 1);
    assert_eq!(tx.stats().recoveries, 1);
    assert_eq!(tx.stats().submitted, 17);
    assert_eq!(tx.stats().presented, 9);
    assert_eq!(tx.stats().latency, Duration::from_millis(1));
    assert_eq!(
        tx.confirm_presented(g, 18),
        Err(EngineError::Timeline(TimelineError::OutOfOrder))
    );
    tx.confirm_presented(g, 17).unwrap();
    tx.push(g, &[4.0; 3]).unwrap();
    tx.end_input(g).unwrap();
    assert_eq!(tx.push(g, &[1.0]), Err(EngineError::InputEnded));
    let tail = pull(&mut rx, &mut out);
    assert_eq!((tail.state, tail.media_frames), (RenderState::Drained, 3));
    assert_eq!(out[..3], [4.; 3]);
    assert_eq!(out[3..], [0.; 9]);
    assert_eq!(pull(&mut rx, &mut out).state, RenderState::Drained);
    assert_eq!(tx.stats().submitted, 20);
    assert_eq!(tx.stats().media_frames, 20);
    assert_eq!(tx.stats().silence_frames, 50);
    assert_eq!(tx.stats().underruns, 1);
}

#[test]
fn full_ring_backpressure_and_partial_wrap_preserve_order() {
    let (mut tx, mut rx) = small();
    let g = ticket(1);
    let input: Vec<f32> = (0..2048).map(|n| n as f32).collect();
    assert_eq!(tx.push(g, &input), Ok(16));
    let mut out = [0.0; 11];
    let mut consumed = 0;
    for n in [3, 7, 11, 5].into_iter().cycle().take(200) {
        assert_eq!(tx.free_frames(), 0);
        let report = pull(&mut rx, &mut out[..n]);
        assert_eq!(report.media_frames, n);
        assert_eq!(&out[..n], &input[consumed..consumed + n]);
        assert_eq!(tx.push(g, &input), Ok(0)); // playback latency retains credit
        tx.confirm_presented(g, report.submitted()).unwrap();
        assert_eq!(tx.free_frames(), n);
        assert_eq!(tx.push(g, &input[consumed + 16..]), Ok(n));
        consumed += n;
    }
    assert_eq!(tx.stats().peak_queued_frames, 16);
    assert_eq!(tx.stats().peak_pending_frames, 16);
}

#[test]
fn six_hundred_ms_offer_is_bounded_across_formats() {
    for rate in [8_000u32, 44_100, 48_000, 96_000] {
        for channels in [1, 2] {
            let (mut tx, mut rx) = channel(
                format(rate, channels, 1024),
                SessionLimits::default(),
                ticket(1),
            )
            .unwrap();
            let n = rate as usize;
            let ch = usize::from(channels);
            let src = vec![0.25; n * 6 / 10 * ch];
            let g = tx.geometry();
            assert_eq!(g.prefill, n / 5);
            assert_eq!(g.capacity, n / 2);
            assert_eq!(g.pcm_bytes, g.capacity * ch * 4);
            assert!(g.pcm_bytes <= 4_194_304);
            assert_eq!(tx.push(ticket(1), &src), Ok(g.capacity));
            tx.set_running(true);
            let mut out = vec![0.; 1024 * ch];
            for size in [1, 63, 127, 256, 1024] {
                let dst = &mut out[..size * ch];
                assert_eq!(pull(&mut rx, dst).media_frames, size);
                assert!(dst.iter().all(|&v| v == 0.25));
                assert_eq!(tx.free_frames(), 0);
            }
            assert_eq!(tx.stats().latency, Duration::from_millis(500));
            assert_eq!(tx.stats().peak_pending_frames, g.capacity);
        }
    }
}

#[test]
fn reset_fences_first_and_partial_blocks_and_stale_feedback() {
    let (mut tx, mut rx) = small();
    tx.push(ticket(1), &[1.; 12]).unwrap();
    tx.reset(ticket(2)).unwrap();
    tx.push(ticket(2), &[2.; 12]).unwrap();
    tx.set_running(true);
    let mut out = [0.; 4];
    let old = pull(&mut rx, &mut out);
    assert_eq!(out, [2.; 4]);
    tx.reset(ticket(3)).unwrap();
    assert_eq!(tx.stats().discarded_frames, 20);
    assert_eq!(
        tx.confirm_presented(old.generation(), old.submitted()),
        Err(STALE)
    );
    assert_eq!(tx.push(ticket(2), &[2.; 4]), Err(STALE));
    assert_eq!(tx.end_input(ticket(2)), Err(STALE));
    assert_eq!(tx.reset(ticket(3)), Err(STALE));
    tx.push(ticket(3), &[3.; 8]).unwrap();
    assert_eq!(pull(&mut rx, &mut out).state, RenderState::Inactive);
    tx.set_running(true);
    assert_eq!(pull(&mut rx, &mut out).submitted(), 4);
    assert_eq!(out, [3.; 4]);
    tx.reset(ticket(u64::MAX)).unwrap();
    assert_eq!(tx.reset(ticket(1)), Err(STALE));
}

#[test]
fn gain_and_reconnect_are_independent_of_media_time() {
    let (mut tx, mut rx) = small();
    tx.push(ticket(1), &[-0.75; 16]).unwrap();
    let mut out = [0.; 3];
    for gain in [1.0, 0.5, 0.0] {
        tx.set_volume(gain).unwrap();
        tx.set_connected(false);
        let before = tx.stats();
        assert_eq!(pull(&mut rx, &mut out).state, RenderState::Inactive);
        assert_eq!(out, [0.; 3]);
        assert_eq!(before.queued_frames, tx.stats().queued_frames);
        tx.set_connected(true);
        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.1, 1.1] {
            assert_eq!(tx.set_volume(invalid), Err(EngineError::InvalidVolume));
        }
        assert_eq!(pull(&mut rx, &mut out).media_frames, 3);
        assert_eq!(out, [-0.75 * gain; 3]);
    }
    assert_eq!(tx.stats().media_frames, 9);
    assert_eq!(tx.stats().silence_frames, 9);
    assert_eq!(tx.stats().reconnections, 3);
}

#[test]
fn seeded_4096_operations_match_a_reference_fifo() {
    let (mut tx, mut rx) = small();
    let mut queue = VecDeque::new();
    let mut g = ticket(1);
    let mut seed = 0x6a09_e667_u32;
    let mut prime = true;
    let mut connected = true;
    let mut gain = 1.0;
    let mut submitted = 0;
    for i in 1..=4096 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let n = (seed as usize >> 16) % 25;
        match seed % 19 {
            0 => {
                g = g.next().unwrap();
                tx.reset(g).unwrap();
                tx.set_running(true);
                prime = true;
                queue.clear();
                submitted = 0;
            }
            1 => {
                connected = !connected;
                tx.set_connected(connected);
            }
            2 => {
                gain = [0.0, 0.5, 1.0][n % 3];
                tx.set_volume(gain).unwrap();
            }
            3..=10 => {
                let block = vec![i as f32; n];
                let count = n.min(16 - queue.len());
                assert_eq!(tx.push(g, &block), Ok(count));
                queue.extend(&block[..count]);
            }
            _ => {
                let mut dst = vec![f32::NAN; n];
                let report = pull(&mut rx, &mut dst);
                let active = n != 0 && connected && (!prime || queue.len() >= 8);
                let take = if active { n.min(queue.len()) } else { 0 };
                assert_eq!(report.media_frames, take);
                for sample in &dst[..take] {
                    let expected: f32 = queue.pop_front().unwrap();
                    assert_eq!(*sample, expected * gain);
                }
                assert!(dst[take..].iter().all(|&s| s == 0.));
                if active {
                    prime = queue.len() < 2;
                }
                submitted += take as u64;
                tx.confirm_presented(g, submitted).unwrap();
            }
        }
        let stats = tx.stats();
        assert_eq!(stats.submitted, submitted);
        assert_eq!(stats.queued_frames, queue.len());
        assert!(stats.pending_frames <= 16);
    }
}

#[test]
fn callback_measures_allocations_and_frees_while_producer_is_parked() {
    // Positive control, including a free of storage allocated before the probe.
    let outside = Box::new(7u32);
    let probe = allocation_counter::measure(|| {
        drop(std::hint::black_box(outside));
        drop(std::hint::black_box(Box::new(11u32)));
    });
    assert!(probe.count_total > 0 && probe.count_current < 0);

    let (mut tx, mut rx) = small();
    tx.push(ticket(1), &[0.25; 16]).unwrap();
    let (done, wait) = mpsc::channel();
    let owner = thread::spawn(move || {
        let mut valid = [0.; 13];
        let mut invalid = [0.; 33];
        let info = allocation_counter::measure(|| {
            for _ in 0..1_000 {
                std::hint::black_box(pull(&mut rx, &mut valid));
                std::hint::black_box(pull(&mut rx, &mut invalid));
            }
        });
        done.send((info, rx)).unwrap();
    });
    // The producer does no work until the consumer has finished. The timeout
    // detects a dependency on producer progress, not a hard deadline guarantee.
    let (info, rx) = wait.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(info, allocation_counter::AllocationInfo::default());
    assert_eq!(tx.stats().invalid_requests, 1000);
    assert_eq!(tx.stats().media_frames, 16);
    owner.join().unwrap();
    drop(rx);
}

#[test]
fn concurrent_publication_and_generation_cutover() {
    let (mut tx, mut rx) = small();
    let (start, go) = mpsc::sync_channel(0);
    let (finish, done) = mpsc::sync_channel(0);
    let reader = thread::spawn(move || {
        let mut out = [0.0; 8];
        for index in 1..=256 {
            go.recv().unwrap();
            // Either the render or reset may linearize first.
            let report = pull(&mut rx, &mut out);
            if report.media_frames > 0 {
                assert_eq!(report.generation(), ticket(index));
                assert_eq!(out, [index as f32; 8]);
            } else {
                assert_eq!(out, [0.; 8]);
            }
            go.recv().unwrap();
            assert_eq!(pull(&mut rx, &mut out).generation(), ticket(index + 1));
            assert_eq!(out, [0.; 8]);
            finish.send(()).unwrap();
        }
        rx
    });
    for index in 1..=256 {
        tx.push(ticket(index), &[index as f32; 16]).unwrap();
        tx.set_running(true);
        start.send(()).unwrap();
        tx.reset(ticket(index + 1)).unwrap();
        start.send(()).unwrap();
        done.recv().unwrap();
    }
    drop(reader.join().unwrap());
}

fn wav(frames: usize, value: i16) -> Vec<u8> {
    wave_format(frames, value, RATE, 1)
}
fn wave_format(frames: usize, value: i16, rate: u32, channels: u16) -> Vec<u8> {
    let size = frames as u32 * u32::from(channels) * 2;
    let mut bytes = Vec::from(*b"RIFF");
    bytes.extend((36 + size).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(channels.to_le_bytes());
    bytes.extend(rate.to_le_bytes());
    bytes.extend((rate * u32::from(channels) * 2).to_le_bytes());
    bytes.extend((channels * 2).to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(size.to_le_bytes());
    for i in 0..frames {
        for channel in 0..channels {
            bytes.extend((value + (i % 251) as i16 + channel as i16).to_le_bytes());
        }
    }
    bytes
}
fn open(session: &Session, bytes: Vec<u8>) {
    session
        .open(MediaInput::from_bytes(bytes), SourceHint::new())
        .unwrap();
    let ready = session.wait_settled();
    assert_eq!(ready.state, PlaybackState::Ready, "{:?}", ready.last_error);
    assert_eq!(ready.output_mode, OutputMode::HeadlessCallback);
    assert!(!ready.audible_output);
}
fn ready() -> (Session, Renderer) {
    let (session, rx) = Session::with_realtime(
        SessionLimits::default(),
        format(RATE, 1, MAX_CALLBACK_FRAMES),
    )
    .unwrap();
    open(&session, wav(28_800, 2000));
    session.play().unwrap();
    assert_eq!(session.wait_for_buffered_frames(9_600).queued_frames, 9_600);
    (session, rx)
}

#[test]
fn session_seek_replacement_and_segment_drop_all_old_samples() {
    let (s, mut rx) = ready();
    s.seek(at(19)).unwrap();
    s.wait_settled();
    let first = s.wait_for_buffered_frames(9_600);
    assert_eq!(first.queued_frames, 9_600);
    let mut out = [0.0; 113];
    let old = pull(&mut rx, &mut out);
    assert_eq!(out[0], 2019.0 / 32768.0);
    for frame in 101..=110 {
        s.seek(at(frame)).unwrap();
    }
    assert_eq!(s.present_callback(old), Err(STALE));
    assert_eq!(s.wait_settled().state, PlaybackState::Playing);
    s.wait_for_buffered_frames(9_600);
    let report = pull(&mut rx, &mut out);
    for (i, v) in out.iter().enumerate() {
        assert_eq!(*v, (2110 + i) as f32 / 32768.);
    }
    s.present_callback(report).unwrap();
    assert_eq!(s.snapshot().position(), Some(at(223)));
    s.pause().unwrap();
    s.seek(at(512)).unwrap();
    assert_eq!(s.wait_settled().state, PlaybackState::Paused);
    assert_eq!(pull(&mut rx, &mut out).media_frames, 0);
    assert_eq!(s.snapshot().position(), Some(at(512)));
    s.play().unwrap();
    s.wait_for_buffered_frames(9_600);
    let stale = pull(&mut rx, &mut out);
    open(&s, wav(20_000, -4000));
    assert_eq!(s.present_callback(stale), Err(STALE));
    assert!(s.transport_stats().unwrap().discarded_frames >= 9_600);
    let track = s.snapshot().selected_track.unwrap().track;
    let seg = Segment::new(SegmentId::new(1).unwrap(), track, at(7), at(30)).unwrap();
    s.set_segment(Some(seg)).unwrap();
    assert_eq!(s.wait_settled().state, PlaybackState::Paused);
    s.play().unwrap();
    s.wait_for_buffered_frames(9_600);
    let tail = pull(&mut rx, &mut out);
    assert_eq!(tail.media_frames, 23);
    assert_eq!(out[0], -3993.0 / 32768.0);
    assert!(out[23..].iter().all(|&v| v == 0.));
    assert_eq!(s.snapshot().state, PlaybackState::Playing);
    s.present_callback(tail).unwrap();
    assert_eq!(s.snapshot().position(), Some(at(30)));
    assert_eq!(s.snapshot().state, PlaybackState::Ended);
    s.close().unwrap();
}

#[test]
fn session_backpressure_delayed_presentation_and_zero_fill() {
    let (s, mut rx) = ready();
    assert!(s.submit_to_sink(32).is_err());
    s.set_volume(0.5).unwrap();
    let mut dst = vec![0.; 10_000];
    let report = pull(&mut rx, &mut dst);
    assert_eq!((report.media_frames, report.silence_frames), (9600, 400));
    assert_eq!(dst[0], 1000.0 / 32768.0);
    let stats = s.transport_stats().unwrap();
    assert_eq!((stats.submitted, stats.presented), (9_600, 0));
    let c = s.snapshot().clock.unwrap();
    assert!(c.decoded >= c.queued && c.queued >= c.submitted);
    assert_eq!(c.submitted, at(9600));
    assert_eq!(c.position(), at(0));
    s.present_callback(report).unwrap();
    assert_eq!(s.snapshot().position(), Some(at(9600)));
    for _ in 0..2 {
        assert_eq!(s.wait_for_buffered_frames(9_600).queued_frames, 9_600);
        let report = pull(&mut rx, &mut dst);
        assert_eq!(report.media_frames, 9_600);
        s.present_callback(report).unwrap();
    }
    assert_eq!(s.snapshot().state, PlaybackState::Ended);
    let stats = s.transport_stats().unwrap();
    assert_eq!(stats.pending_frames, 0);
    assert_eq!(stats.media_frames, 28_800);
    assert_eq!(stats.silence_frames, 1_200);
    assert!(stats.peak_pending_frames <= 24_000);
    eprintln!(
        "600ms 48k mono, peak registered {} frames ({} bytes), peak queued {}, reserved {} bytes",
        stats.peak_pending_frames,
        4 * stats.peak_pending_frames,
        stats.peak_queued_frames,
        stats.geometry.pcm_bytes
    );
    assert_eq!(stats.geometry.capacity + stats.geometry.scratch, 24_000);
    assert_eq!(stats.geometry.pcm_bytes, 96_000);
    assert_eq!(stats.queued_frames, 0);
    assert_eq!(
        s.poll_events()
            .iter()
            .filter(|e| matches!(e, SessionEvent::EndOfStream { .. }))
            .count(),
        1
    );
    s.close().unwrap();
}

#[test]
fn interrupted_session_preserves_unread_frames_and_requires_recovery() {
    let (s, mut rx) = ready();
    let mut dst = [0.; 121];
    let report = pull(&mut rx, &mut dst);
    s.present_callback(report).unwrap();
    s.set_output_connected(false).unwrap();
    assert_eq!(s.snapshot().state, PlaybackState::Interrupted);
    assert!(!s.snapshot().sink_connected);
    assert_eq!(s.recover_sink(), Err(EngineError::SinkDisconnected));
    let prior = s.transport_stats().unwrap();
    assert_eq!(pull(&mut rx, &mut dst).state, RenderState::Inactive);
    assert_eq!(dst, [0.; 121]);
    assert_eq!(s.transport_stats().unwrap().submitted, prior.submitted);
    s.set_output_connected(true).unwrap();
    assert_eq!(pull(&mut rx, &mut dst).media_frames, 0);
    s.recover_sink().unwrap();
    s.set_volume(0.).unwrap();
    assert_eq!(pull(&mut rx, &mut dst).media_frames, 121);
    assert_eq!(dst, [0.; 121]);
    s.set_volume(1.).unwrap();
    let next = pull(&mut rx, &mut dst);
    assert_eq!(dst[0], 2242. / 32768.);
    s.present_callback(next).unwrap();
    assert_eq!(s.snapshot().position(), Some(at(363)));
    s.stop().unwrap();
    assert!(!s.snapshot().worker_alive);
    assert_eq!(pull(&mut rx, &mut dst).media_frames, 0);
    open(&s, wav(100, -2000));
    s.play().unwrap();
    s.wait_for_buffered_frames(9600);
    assert_eq!(pull(&mut rx, &mut dst).media_frames, 100);
    assert_eq!(dst[0], -2000. / 32768.);
    drop(s);
    assert_eq!(pull(&mut rx, &mut dst).state, RenderState::Inactive);
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../mediafacet-decode/tests/fixtures")
            .join(name),
    )
    .unwrap()
}

#[test]
fn flac_without_duration_drains_after_the_last_presented_frame() {
    let mut flac = fixture("pulse.flac");
    flac[21] &= 0xf0;
    flac[22..26].fill(0);
    let limits = SessionLimits {
        target_buffer_ms: 125,
        ..SessionLimits::default()
    };
    let (s, mut rx) = Session::with_realtime(limits, format(RATE, 2, 6000)).unwrap();
    open(&s, flac);
    assert!(
        s.snapshot()
            .selected_track
            .unwrap()
            .track
            .duration
            .is_none()
    );
    s.play().unwrap();
    let mut out = vec![0.; 12_000];
    for _ in 0..10 {
        assert_eq!(s.wait_for_buffered_frames(6000).queued_frames, 6000);
        let report = pull(&mut rx, &mut out);
        assert_eq!(report.media_frames, 6000);
        s.present_callback(report).unwrap();
    }
    let ended = s.wait_for_buffered_frames(1);
    assert_eq!(ended.state, PlaybackState::Ended);
    assert_eq!(ended.position(), Some(at(60_000)));
    assert_eq!(pull(&mut rx, &mut out).media_frames, 0);
    assert_eq!(s.transport_stats().unwrap().media_frames, 60_000);
    s.close().unwrap();
}

#[test]
fn compressed_sources_trim_to_the_requested_frame_and_seek_to_empty_end() {
    for name in [
        "pulse.flac",
        "pulse.mp3",
        "pulse-vbr.mp3",
        #[cfg(feature = "aac")]
        "pulse.m4a",
    ] {
        let (s, mut rx) =
            Session::with_realtime(SessionLimits::default(), format(RATE, 2, 1200)).unwrap();
        open(&s, fixture(name));
        let end = s.snapshot().selected_track.unwrap().track.duration.unwrap();
        s.seek(at(24_000)).unwrap();
        s.wait_settled();
        s.play().unwrap();
        let primed = s.wait_for_buffered_frames(9600);
        assert_eq!(primed.queued_frames, 9600, "{name} {:?}", primed.last_error);
        let mut dst = vec![0.; 2400];
        let report = pull(&mut rx, &mut dst);
        assert_eq!(report.media_frames, 1200);
        let mut reference = mediafacet_decode::BoundedDecoder::open(
            Cursor::new(fixture(name)),
            mediafacet_decode::OpenOptions::default(),
        )
        .unwrap();
        reference.seek(at(24_000)).unwrap();
        let mut expected = Vec::new();
        while expected.len() < 4800 {
            let block = reference.decode_next().unwrap().unwrap();
            let begin = block
                .start
                .to_frames(RATE, mediafacet_core::time::Rounding::Floor)
                .unwrap()
                .get();
            let discard = (24_000 - begin).max(0) as usize;
            expected.extend(block.samples.into_iter().skip(discard * 2));
        }
        assert_eq!(&dst, &expected[..2400], "{name}");
        s.present_callback(report).unwrap();
        assert_eq!(s.snapshot().position(), Some(at(25_200)));
        if name == "pulse.m4a" {
            // The reviewed AAC fixture has an encoder delay of about 1024 frames.
            // Check both periods against the M04 block API and the delayed pulse.
            let next = pull(&mut rx, &mut dst);
            assert_eq!(next.media_frames, 1200);
            assert_eq!(&dst, &expected[2400..4800]);
            s.present_callback(next).unwrap();
            assert_eq!(s.snapshot().position(), Some(at(26_400)));
        }
        assert!(dst.iter().map(|v| v * v).sum::<f32>() > 24., "{name}");
        s.seek(end).unwrap();
        assert_eq!(s.wait_settled().state, PlaybackState::Ended);
        assert_eq!(pull(&mut rx, &mut dst).media_frames, 0);
        s.close().unwrap();
    }
}

#[test]
fn incompatible_format_and_packet_over_budget_fail_before_publication() {
    let limits = SessionLimits {
        max_buffer_bytes: 1024,
        ..SessionLimits::default()
    };
    let (s, mut rx) = Session::with_realtime(limits, format(RATE, 2, 64)).unwrap();
    s.open(MediaInput::from_bytes(wav(4000, 0)), SourceHint::new())
        .unwrap();
    assert_eq!(
        s.wait_settled().last_error,
        Some(EngineError::OutputFormatMismatch)
    );
    open(&s, fixture("pulse.flac"));
    s.play().unwrap();
    let failed = s.wait_settled();
    assert_eq!(failed.state, PlaybackState::Failed);
    assert_eq!(
        failed.last_error,
        Some(EngineError::Decode(DecodeError::BudgetExceeded {
            limit: 64
        }))
    );
    let stats = s.transport_stats().unwrap();
    assert_eq!(stats.geometry.pcm_bytes, 1024);
    assert_eq!(stats.pending_frames, 0);
    assert_eq!(pull(&mut rx, &mut [1.; 128]).media_frames, 0);
    s.close().unwrap();
}

struct BlockedReader {
    data: Cursor<Vec<u8>>,
    entered: Option<mpsc::Sender<()>>,
    release: std::sync::Mutex<mpsc::Receiver<()>>,
}
impl Read for BlockedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(tx) = self.entered.take() {
            tx.send(()).unwrap();
            self.release
                .get_mut()
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .map_err(|_| io::ErrorKind::TimedOut)?;
        }
        self.data.read(buf)
    }
}
impl Seek for BlockedReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.data.seek(pos)
    }
}

#[test]
fn stop_and_close_retire_audio_before_joining_a_blocked_worker() {
    for close in [false, true] {
        let (s, mut rx) = ready();
        let (tx, entered) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let req = s
            .open(
                MediaInput::from_reader(BlockedReader {
                    data: Cursor::new(wav(2000, 1)),
                    entered: Some(tx),
                    release: std::sync::Mutex::new(wait),
                }),
                SourceHint::new(),
            )
            .unwrap();
        entered.recv_timeout(Duration::from_secs(10)).unwrap();
        let pinned = s.snapshot().generation;
        thread::scope(|scope| {
            let joining = scope.spawn(|| if close { s.close() } else { s.stop() });
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while s.snapshot().generation == pinned {
                assert!(std::time::Instant::now() < deadline);
                thread::yield_now();
            }
            let mut dst = [f32::NAN; 96];
            assert_eq!(pull(&mut rx, &mut dst).state, RenderState::Inactive);
            assert_eq!(dst, [0.; 96]);
            release.send(()).unwrap();
            joining.join().unwrap().unwrap();
        });
        let snapshot = s.snapshot();
        assert_eq!(
            snapshot.state,
            if close {
                PlaybackState::Closed
            } else {
                PlaybackState::Idle
            }
        );
        assert!(!snapshot.worker_alive);
        assert_eq!(s.poll_events().iter().filter(|e|matches!(e,
            SessionEvent::CommandFinished{request_id,outcome:mediafacet_engine::CommandOutcome::Cancelled,..} if *request_id==req
        )).count(),1);
    }
}

#[test]
fn snapshot_collects_submission_before_any_feedback() {
    let (s, mut rx) =
        Session::with_realtime(SessionLimits::default(), format(RATE, 1, 64)).unwrap();
    open(&s, wav(100, 42));
    s.play().unwrap();
    assert_eq!(s.wait_for_buffered_frames(9600).queued_frames, 100);
    let first = pull(&mut rx, &mut [0.; 64]);
    let snap = s.snapshot();
    let clock = snap.clock.unwrap();
    assert_eq!(clock.submitted, at(64));
    assert_eq!(clock.position(), at(0));
    assert_eq!((snap.queued_frames, snap.queued_bytes), (36, 144));
    let second = pull(&mut rx, &mut [0.; 64]);
    s.present_callback(first).unwrap();
    assert_eq!(s.snapshot().position(), Some(at(64)));
    s.present_callback(second).unwrap();
    assert_eq!(s.snapshot().state, PlaybackState::Ended);
}

#[test]
fn reopening_cannot_resume_a_disconnected_endpoint() {
    let (s, mut rx) = ready();
    let old = pull(&mut rx, &mut [0.; 64]);
    s.set_output_connected(false).unwrap();
    s.stop().unwrap();
    open(&s, wav(100, 42));
    assert_eq!(s.play(), Err(EngineError::SinkDisconnected));
    assert_eq!(s.snapshot().state, PlaybackState::Ready);
    assert_eq!(s.present_callback(old), Err(STALE));
    assert_eq!(s.snapshot().rejected_stale_reports, 1);
    s.set_output_connected(true).unwrap();
    s.play().unwrap();
    assert_eq!(s.wait_for_buffered_frames(9600).queued_frames, 100);
    assert_eq!(pull(&mut rx, &mut [0.; 64]).media_frames, 64);
}

#[test]
fn simultaneous_push_and_pull_across_256_wraps() {
    let (mut tx, mut rx) = small();
    let g = ticket(1);
    let burst = |i: usize| std::array::from_fn::<f32, 8, _>(|j| (i * 8 + j) as f32);
    tx.push(g, &burst(0)).unwrap();
    let (start, go) = mpsc::sync_channel(0);
    let (finish, done) = mpsc::sync_channel(0);
    let reader = thread::spawn(move || {
        for i in 0..512 {
            go.recv().unwrap();
            let mut dst = [0.; 8];
            let report = pull(&mut rx, &mut dst);
            assert_eq!(report.media_frames, 8);
            assert_eq!(dst, burst(i));
            finish.send(report.submitted()).unwrap();
        }
        rx
    });
    for i in 1..=512 {
        // The preceding burst is already available. Either ordering of
        // publishing its successor and reading this burst must work.
        start.send(()).unwrap();
        assert_eq!(tx.push(g, &burst(i)), Ok(8));
        tx.confirm_presented(g, done.recv().unwrap()).unwrap();
    }
    let mut rx = reader.join().unwrap();
    let mut dst = [0.; 8];
    assert_eq!(pull(&mut rx, &mut dst).media_frames, 8);
    assert_eq!(dst, burst(512));
    assert_eq!(tx.stats().underruns, 0);
    for _ in 0..4 {
        assert_eq!(pull(&mut rx, &mut dst).media_frames, 0);
    }
    assert_eq!(tx.stats().underruns, 1);
}

#[test]
fn measured_wrap_eof_zero_and_inactive_paths() {
    let (mut tx, mut rx) = small();
    tx.push(ticket(1), &[0.25; 16]).unwrap();
    let first = pull(&mut rx, &mut [0.; 11]);
    tx.confirm_presented(ticket(1), first.submitted()).unwrap();
    tx.push(ticket(1), &[0.5; 11]).unwrap();
    tx.end_input(ticket(1)).unwrap();
    let mut dst = [0.; 17];
    let info = allocation_counter::measure(|| {
        std::hint::black_box(pull(&mut rx, &mut []));
        std::hint::black_box(pull(&mut rx, &mut dst));
        std::hint::black_box(pull(&mut rx, &mut [0.; 4]));
    });
    assert_eq!(info, allocation_counter::AllocationInfo::default());
    assert_eq!(dst[..5], [0.25; 5]);
    assert_eq!(dst[5..16], [0.5; 11]);
    assert_eq!(dst[16], 0.);
    tx.set_running(false);
    let inactive = allocation_counter::measure(|| {
        std::hint::black_box(pull(&mut rx, &mut dst));
    });
    assert_eq!(inactive, allocation_counter::AllocationInfo::default());
    assert_eq!(dst, [0.; 17]);
}

#[test]
fn worker_caps_unreachable_target_and_accounts_for_all_inflight_pcm() {
    let limits = SessionLimits {
        target_buffer_ms: 500,
        ..SessionLimits::default()
    };
    let (s, mut rx) =
        Session::with_realtime(limits, format(96_000, 2, MAX_CALLBACK_FRAMES)).unwrap();
    open(&s, wave_format(57_600, 90, 96_000, 2));
    s.play().unwrap();
    let full = s.wait_for_buffered_frames(usize::MAX);
    let initial = s.transport_stats().unwrap();
    let g = initial.geometry;
    assert_eq!(
        (g.capacity, g.scratch, g.prefill, g.pcm_bytes),
        (31_616, 16_384, 31_616, 384_000)
    );
    assert_eq!(full.queued_frames, g.capacity);
    assert_eq!(initial.pending_frames, g.capacity + initial.staged_frames);
    assert!(initial.staged_frames <= g.scratch);
    let mut dst = vec![0.; 2 * MAX_CALLBACK_FRAMES];
    let mut count = 0;
    while count < 57_600 {
        let report = pull(&mut rx, &mut dst);
        assert!(report.media_frames > 0);
        for (i, &pair) in dst[..report.media_frames * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .enumerate()
        {
            let expected = 90 + (count + i) % 251;
            assert_eq!(
                pair,
                [expected as f32 / 32768., (expected + 1) as f32 / 32768.]
            );
        }
        count += report.media_frames;
        let pending = s.transport_stats().unwrap();
        assert_eq!(
            pending.pending_frames,
            pending.staged_frames
                + pending.queued_frames
                + (pending.submitted - pending.presented) as usize
        );
        assert!(pending.latency <= Duration::from_millis(500));
        assert!(pending.peak_pending_frames <= 48_000);
        s.present_callback(report).unwrap();
        s.wait_for_buffered_frames(usize::MAX);
    }
    let stats = s.transport_stats().unwrap();
    assert_eq!(count, 57_600);
    assert_eq!(stats.pending_frames, 0);
    assert_eq!(stats.peak_queued_frames, g.capacity);
    assert_eq!(s.snapshot().state, PlaybackState::Ended);
    eprintln!(
        "600ms 96k stereo, peak registered {} frames ({} bytes), peak queued {}, reserved {} bytes",
        stats.peak_pending_frames,
        8 * stats.peak_pending_frames,
        stats.peak_queued_frames,
        g.pcm_bytes
    );
}
