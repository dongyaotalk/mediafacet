use mediafacet_core::TimelineError as Error;
use mediafacet_core::clock::{ClockKey, ClockState, Confidence, FakeClock, Presentation, Progress};
use mediafacet_core::segment::{
    AnchorId, Generation, Segment, SegmentId, SourceId, Track, TrackId,
};
use mediafacet_core::time::{FrameCount, MediaTime, Rounding, TimeBase};

fn at(ticks: i64, rate: u32) -> MediaTime {
    MediaTime::new(ticks, TimeBase::from_rate(rate).unwrap()).unwrap()
}

fn track(duration: Option<MediaTime>) -> Track {
    Track {
        source: SourceId::new(1).unwrap(),
        id: TrackId::new(2).unwrap(),
        duration,
    }
}

fn clock(duration: Option<MediaTime>) -> (FakeClock, ClockKey) {
    let key = ClockKey {
        track: track(duration),
        generation: Generation::new(1).unwrap(),
    };
    let mut clock = FakeClock::new(key, at(0, 48_000)).unwrap();
    assert_eq!(clock.snapshot().state, ClockState::Paused);
    clock.set_state(ClockState::Running);
    (clock, key)
}

fn submit(clock: &mut FakeClock, key: ClockKey, end: MediaTime) {
    for report in [
        Progress::Decoded(end),
        Progress::Queued(end),
        Progress::Submitted(end),
    ] {
        clock.report(key, report).unwrap();
    }
}

fn feedback(ticks: i64) -> Progress {
    Progress::Presented {
        ticks,
        base: TimeBase::from_rate(48_000).unwrap(),
        confidence: Confidence::Exact,
    }
}

#[test]
fn invalid_values_have_distinct_errors() {
    assert_eq!(TimeBase::new(1, 0), Err(Error::ZeroDenominator));
    assert_eq!(TimeBase::new(0, 1), Err(Error::ZeroNumerator));
    assert_eq!(MediaTime::new(-1, at(0, 1).base()), Err(Error::Negative));
    assert_eq!(FrameCount::new(i64::MIN), Err(Error::Negative));
    assert_eq!(
        at(1, 1).to_frames(0, Rounding::Floor),
        Err(Error::ZeroDenominator)
    );
    assert_eq!(SourceId::new(0), Err(Error::ZeroId));
    assert_eq!(TrackId::new(0), Err(Error::ZeroId));
    assert_eq!(SegmentId::new(0), Err(Error::ZeroId));
    assert_eq!(Generation::new(0), Err(Error::ZeroId));
}

#[test]
fn two_hours_of_absolute_frame_positions_do_not_drift() {
    for (source, target) in [(44_100, 48_000), (48_000, 44_100)] {
        let total = i64::from(source) * 7200;
        let block = FrameCount::new(1024).unwrap();
        let mut frames = FrameCount::new(0).unwrap();
        for _ in 0..total / block.get() {
            frames = frames.checked_add(block).unwrap();
        }
        frames = frames
            .checked_add(FrameCount::new(total % block.get()).unwrap())
            .unwrap();
        let time = frames.at_rate(source).unwrap();
        assert_eq!(time, at(7200, 1));
        assert_eq!(
            time.to_frames(target, Rounding::Nearest).unwrap().get(),
            i64::from(target) * 7200
        );
        for offset in -1..=1 {
            let original = at(total + offset, source);
            let converted = original.to_frames(target, Rounding::Nearest).unwrap();
            let back = converted
                .at_rate(target)
                .unwrap()
                .to_frames(source, Rounding::Nearest)
                .unwrap();
            assert_eq!(back.get(), total + offset);
        }
    }
}

#[test]
fn every_resampling_phase_is_within_half_a_target_frame() {
    // 44_100 / 48_000 reduces to 147 / 160. Sweep a full cycle near two hours.
    for (source, target, period) in [(44_100, 48_000, 147), (48_000, 44_100, 160)] {
        let end = i64::from(source) * 7200;
        for tick in end - period..end {
            let time = at(tick, source);
            let floor = time.to_frames(target, Rounding::Floor).unwrap();
            let ceil = time.to_frames(target, Rounding::Ceil).unwrap();
            let nearest = time.to_frames(target, Rounding::Nearest).unwrap();
            assert!(floor.at_rate(target).unwrap() <= time);
            assert!(ceil.at_rate(target).unwrap() >= time);
            assert!(ceil.get() - floor.get() <= 1);
            let error = nearest.get() * i64::from(source) - tick * i64::from(target);
            assert!(2 * error.abs() <= i64::from(source));
        }
    }
}

#[test]
fn rounding_is_explicit_in_both_directions_and_at_ties() {
    for (time, rate, expected) in [
        (at(1, 44_100), 48_000, [1, 2, 1]),
        (at(1, 48_000), 44_100, [0, 1, 1]),
        (at(1, 2), 1, [0, 1, 1]),
        (at(147, 44_100), 48_000, [160; 3]),
    ] {
        let actual = [Rounding::Floor, Rounding::Ceil, Rounding::Nearest]
            .map(|mode| time.to_frames(rate, mode).unwrap().get());
        assert_eq!(actual, expected);
    }
    let pts = MediaTime::new(30, TimeBase::new(1001, 30_000).unwrap()).unwrap();
    assert_eq!(pts, at(1001, 1000));
    assert_eq!(
        pts.rescale(TimeBase::from_rate(90_000).unwrap(), Rounding::Floor)
            .unwrap()
            .ticks(),
        90_090
    );
}

#[test]
fn wide_products_are_exact_and_narrowing_never_wraps() {
    let max = FrameCount::new(i64::MAX).unwrap();
    assert_eq!(
        max.checked_add(FrameCount::new(1).unwrap()),
        Err(Error::Overflow)
    );
    let base = TimeBase::new(u32::MAX, u32::MAX).unwrap();
    let largest = MediaTime::new(i64::MAX, base).unwrap();
    assert_eq!(largest, at(i64::MAX, 1));
    assert_eq!(
        largest.rescale(base, Rounding::Ceil).unwrap().ticks(),
        i64::MAX
    );
    let slow = MediaTime::new(i64::MAX, TimeBase::new(u32::MAX, 1).unwrap()).unwrap();
    assert!(slow > largest);
    assert_eq!(
        slow.to_frames(u32::MAX, Rounding::Nearest),
        Err(Error::Overflow)
    );
    assert_eq!(
        at(i64::MAX, 1).to_frames(2, Rounding::Floor),
        Err(Error::Overflow)
    );
}

#[test]
fn cue_display_rounding_never_moves_pcm_endpoints() {
    let id = SegmentId::new(9).unwrap();
    let mut segment = Segment::new(id, track(None), at(1, 75), at(2, 75)).unwrap();
    segment.anchor = Some(AnchorId::new(8).unwrap());
    assert_eq!(segment.track().id, TrackId::new(2).unwrap());
    assert_eq!(segment.anchor.unwrap().get(), 8);
    let display = TimeBase::from_rate(1000).unwrap();
    let endpoints = [segment.start(), segment.end()];
    assert_eq!(
        endpoints.map(|t| t.rescale(display, Rounding::Nearest).unwrap().ticks()),
        [13, 27]
    );
    for (rate, start, end) in [(44_100, 588, 1176), (48_000, 640, 1280)] {
        assert_eq!(
            endpoints.map(|t| t.to_frames(rate, Rounding::Floor).unwrap().get()),
            [start, end]
        );
        assert!(!segment.contains(at(start - 1, rate)));
        assert!(segment.contains(at(start, rate)));
        assert!(segment.contains(at(start + 1, rate)));
        assert!(segment.contains(at(end - 1, rate)));
        assert!(!segment.contains(at(end, rate)));
        assert!(!segment.contains(at(end + 1, rate)));
    }
}

#[test]
fn segments_reject_empty_reversed_and_out_of_bounds_ranges() {
    let source = track(Some(at(1, 1)));
    let id = SegmentId::new(1).unwrap();
    let end = at(48_000, 48_000);
    assert_eq!(
        Segment::new(id, source, at(75, 75), end),
        Err(Error::EmptySegment)
    );
    assert_eq!(
        Segment::new(id, source, end, at(1, 2)),
        Err(Error::ReversedSegment)
    );
    assert_eq!(
        Segment::new(id, source, end, at(48_001, 48_000)),
        Err(Error::OutOfBounds)
    );
    let left = Segment::new(id, source, at(0, 1), at(1, 2)).unwrap();
    let right = Segment::new(SegmentId::new(2).unwrap(), source, at(1, 2), end).unwrap();
    assert!(!left.contains(right.start()));
    assert!(right.contains(left.end()));
    assert!(!right.contains(end));
}

#[test]
fn submission_does_not_claim_presentation() {
    let (mut clock, key) = clock(None);
    clock.report(key, Progress::Decoded(at(4, 1))).unwrap();
    clock.report(key, Progress::Queued(at(3, 1))).unwrap();
    assert_eq!(clock.report(key, feedback(0)), Err(Error::NotSubmitted));
    clock.report(key, Progress::Submitted(at(2, 1))).unwrap();
    let waiting = clock.snapshot();
    assert_eq!(waiting.presented, None);
    assert_eq!(waiting.position(), at(0, 1));
    clock
        .report(
            key,
            Progress::Presented {
                ticks: 44_100,
                base: TimeBase::from_rate(44_100).unwrap(),
                confidence: Confidence::Estimated,
            },
        )
        .unwrap();
    let snapshot = clock.snapshot();
    assert_eq!(
        [
            snapshot.decoded,
            snapshot.queued,
            snapshot.submitted,
            snapshot.position()
        ],
        [at(4, 1), at(3, 1), at(2, 1), at(1, 1)]
    );
    assert_eq!(
        snapshot.presented.unwrap().confidence,
        Confidence::Estimated
    );
}

#[test]
fn unknown_duration_keeps_progress_past_32_bits_and_clamps_negative_feedback() {
    let (mut clock, key) = clock(None);
    let frames = i64::from(u32::MAX) + 42;
    submit(&mut clock, key, at(frames, 48_000));
    clock.report(key, feedback(i64::MIN)).unwrap();
    assert_eq!(clock.snapshot().position(), at(0, 1));
    clock.report(key, feedback(frames)).unwrap();
    assert_eq!(
        clock.snapshot().presented,
        Some(Presentation {
            position: at(frames, 48_000),
            confidence: Confidence::Exact,
        })
    );
    assert_eq!(
        clock.report(key, feedback(frames + 1)),
        Err(Error::OutOfOrder)
    );
}

#[test]
fn known_duration_bounds_feedback_but_never_repairs_bad_commands() {
    let end = at(1, 75);
    let (mut known, key) = clock(Some(end));
    let past = at(641, 48_000);
    let initial = known.snapshot();
    assert_eq!(known.seek(past), Err(Error::OutOfBounds));
    assert_eq!(
        known.report(key, Progress::Decoded(past)),
        Err(Error::OutOfBounds)
    );
    assert_eq!(known.snapshot(), initial);
    submit(&mut known, key, end);
    for (input, expected) in [(639, 639), (640, 640), (641, 640)] {
        known.report(key, feedback(input)).unwrap();
        assert_eq!(known.snapshot().position(), at(expected, 48_000));
    }
    let (mut empty, _) = clock(Some(at(0, 1)));
    assert_eq!(empty.seek(at(1, 48_000)), Err(Error::OutOfBounds));
}

#[test]
fn pause_and_underrun_freeze_source_progress_until_explicit_resume() {
    let (mut clock, key) = clock(None);
    submit(&mut clock, key, at(100, 48_000));
    clock.report(key, feedback(7)).unwrap();
    for state in [ClockState::Paused, ClockState::Underrun] {
        clock.set_state(state);
        let frozen = clock.snapshot();
        assert_eq!(clock.report(key, feedback(8)), Err(Error::Frozen));
        assert_eq!(
            clock.report(key, Progress::Decoded(at(1, 1))),
            Err(Error::Frozen)
        );
        assert_eq!(clock.snapshot(), frozen);
    }
    clock.set_state(ClockState::Running);
    assert_eq!(clock.snapshot().position(), at(7, 48_000));
    clock.report(key, feedback(8)).unwrap();
    assert_eq!(clock.snapshot().position(), at(8, 48_000));
}

#[test]
fn reverse_seek_reanchors_while_paused_and_rejects_old_feedback() {
    let (mut clock, old) = clock(None);
    submit(&mut clock, old, at(3, 1));
    clock.report(old, feedback(96_000)).unwrap();
    clock.set_state(ClockState::Paused);
    let target = at(1, 1);
    let new = clock.seek(target).unwrap();
    assert_eq!(new.generation.get(), 2);
    let reset = clock.snapshot();
    assert_eq!(reset.state, ClockState::Paused);
    assert_eq!(reset.presented, None);
    assert_eq!(
        [
            reset.decoded,
            reset.queued,
            reset.submitted,
            reset.position()
        ],
        [target; 4]
    );
    clock.set_state(ClockState::Running);
    submit(&mut clock, new, at(3, 1));
    assert_eq!(
        clock.report(old, feedback(96_000)),
        Err(Error::StaleGeneration)
    );
    assert_eq!(clock.report(new, feedback(47_999)), Err(Error::OutOfOrder));
    assert_eq!(clock.snapshot().presented, None);
    clock.report(new, feedback(48_001)).unwrap();
    assert_eq!(clock.snapshot().position(), at(48_001, 48_000));
    let third = clock.seek(target).unwrap();
    assert_eq!(third.generation.get(), 3);
    assert_eq!(clock.snapshot().state, ClockState::Running);
}

#[test]
fn generation_exhaustion_never_reuses_a_key() {
    let key = ClockKey {
        track: track(None),
        generation: Generation::new(u64::MAX).unwrap(),
    };
    let mut clock = FakeClock::new(key, at(42, 1)).unwrap();
    let before = clock.snapshot();
    assert_eq!(clock.seek(at(0, 1)), Err(Error::Overflow));
    assert_eq!(clock.snapshot(), before);
}

#[test]
fn invalid_producer_or_pipeline_order_cannot_corrupt_the_snapshot() {
    let (mut clock, key) = clock(None);
    submit(&mut clock, key, at(2, 1));
    clock.report(key, feedback(48_000)).unwrap();
    let before = clock.snapshot();
    let mut foreign = key;
    foreign.track.source = SourceId::new(2).unwrap();
    assert_eq!(
        clock.report(foreign, feedback(48_001)),
        Err(Error::WrongTrack)
    );
    foreign = key;
    foreign.track.id = TrackId::new(3).unwrap();
    assert_eq!(
        clock.report(foreign, feedback(48_001)),
        Err(Error::WrongTrack)
    );
    for report in [
        Progress::Decoded(at(1, 1)),
        Progress::Queued(at(1, 1)),
        Progress::Submitted(at(1, 1)),
        Progress::Queued(at(3, 1)),
        Progress::Submitted(at(3, 1)),
        feedback(47_999),
        feedback(96_001),
    ] {
        assert_eq!(clock.report(key, report), Err(Error::OutOfOrder));
        assert_eq!(clock.snapshot(), before);
    }
}
