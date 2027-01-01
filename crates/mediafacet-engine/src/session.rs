//! Headless playback session API, command dispatch, snapshot inspection and EOF drain.

use crate::transport::{self, OutputFormat, RenderReport, Renderer, TransportStats};
use crate::worker::{
    InFlightRequest, MediaInput, SessionInner, SharedSession, WorkerHandle, WorkerJob,
};
use crate::{
    BoundedEventQueue, CommandKind, CommandOutcome, EngineError, NullSink, PlaybackState,
    RequestId, SessionEvent, SessionId, SessionLimits, SessionSnapshot,
};
use mediafacet_core::TimelineError;
use mediafacet_core::clock::{ClockKey, ClockState, Confidence, Progress};
use mediafacet_core::segment::{Generation, Segment, TrackId};
use mediafacet_core::time::{FrameCount, MediaTime, Rounding, TimeBase};
use mediafacet_decode::{CapabilityAvailability, OpenOptions, SourceHint};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

/// Headless playback session driving a decode worker and either a [`NullSink`] or [`Renderer`].
pub struct Session {
    shared: Arc<SharedSession>,
    worker: Mutex<WorkerHandle>,
}

impl Session {
    /// Create a new idle session with explicit limits and sink handle.
    pub fn new(limits: SessionLimits, sink: NullSink) -> Result<Self, EngineError> {
        limits.validate()?;
        let id = NEXT_SESSION_ID
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| EngineError::Overflow)?;
        let session_id = SessionId::new(id)?;
        let generation = Generation::new(1)?;
        let events = BoundedEventQueue::new(limits.max_event_queue)?;

        let inner = SessionInner {
            session_id,
            limits,
            sink,
            transport: None,
            state: PlaybackState::Idle,
            generation,
            next_request_id: 1,
            next_source_id: 1,
            source_id: None,
            summary: None,
            selected_track: None,
            format: None,
            segment: None,
            volume: 1.0,
            clock: None,
            pcm_queue: VecDeque::new(),
            queued_frames: 0,
            queued_bytes: 0,
            peak_queued_frames: 0,
            peak_queued_bytes: 0,
            decoder_eof: false,
            resume_after_seek: false,
            resume_after_interrupt: false,
            stopping: false,
            worker_alive: false,
            pending_job: None,
            in_flight: None,
            events,
            discarded_prefix_frames: 0,
            discarded_stale_blocks: 0,
            rejected_stale_reports: 0,
            last_error: None,
        };

        let shared = Arc::new(SharedSession {
            active_generation: AtomicU64::new(generation.get()),
            inner: Mutex::new(inner),
            condvar: Condvar::new(),
        });

        Ok(Self {
            shared,
            worker: Mutex::new(WorkerHandle::empty()),
        })
    }

    /// Use a dedicated simulated callback instead of the M05 NullSink. The
    /// negotiated rate and channel count must match each opened source.
    pub fn with_realtime(
        limits: SessionLimits,
        format: OutputFormat,
    ) -> Result<(Self, Renderer), EngineError> {
        let session = Self::new(limits, NullSink::new())?;
        let mut inner = session
            .shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (writer, mut renderer) = transport::worker_channel(format, limits, inner.generation)?;
        renderer.session_id = Some(inner.session_id);
        inner.transport = Some(writer);
        drop(inner);
        Ok((session, renderer))
    }

    /// Collect callback counters and advance Submitted on the control thread.
    pub fn transport_stats(&self) -> Result<TransportStats, EngineError> {
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        let stats = inner.collect_output()?.ok_or(EngineError::InvalidState {
            state: inner.state,
            operation: "transport_stats",
        })?;
        self.shared.condvar.notify_all();
        Ok(stats)
    }

    /// Confirm that a specific simulated callback has been presented. A device
    /// adapter may instead feed delayed positions through report_presented.
    pub fn present_callback(&self, report: RenderReport) -> Result<(), EngineError> {
        let (key, base, ticks) = {
            let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if report.session_id != Some(inner.session_id) || report.generation != inner.generation
            {
                inner.rejected_stale_reports = inner.rejected_stale_reports.saturating_add(1);
                return Err(EngineError::Timeline(TimelineError::StaleGeneration));
            }
            if report.media_frames == 0 {
                return Ok(());
            }
            let clock = inner
                .clock
                .as_ref()
                .ok_or(EngineError::Timeline(TimelineError::StaleGeneration))?
                .snapshot();
            let rate = inner
                .format
                .ok_or(EngineError::OutputFormatMismatch)?
                .sample_rate;
            let ticks = clock
                .anchor
                .to_frames(rate, Rounding::Ceil)?
                .get()
                .checked_add(i64::try_from(report.submitted).map_err(|_| EngineError::Overflow)?)
                .ok_or(EngineError::Overflow)?;
            (clock.key, TimeBase::from_rate(rate)?, ticks)
        };
        self.report_presented(key, ticks, base, Confidence::Exact)
    }

    /// Suspend callback admission on endpoint loss. Reconnection needs an
    /// explicit recover_sink command and does not discard pending media.
    pub fn set_output_connected(&self, connected: bool) -> Result<(), EngineError> {
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.state == PlaybackState::Closed {
            return Err(EngineError::Closed);
        }
        if inner.transport.is_none() || inner.stopping {
            return Err(EngineError::InvalidState {
                state: inner.state,
                operation: "set_output_connected",
            });
        }
        if connected {
            inner.transport.as_mut().unwrap().set_connected(true);
        } else {
            if !matches!(
                inner.state,
                PlaybackState::Playing | PlaybackState::Buffering
            ) {
                return Err(EngineError::InvalidState {
                    state: inner.state,
                    operation: "disconnect",
                });
            }
            inner.require_events(PlaybackState::Interrupted, 1)?;
            inner.transport.as_mut().unwrap().set_connected(false);
            inner.collect_output()?;
            inner.resume_after_interrupt = true;
            inner.last_error = Some(EngineError::SinkDisconnected);
            if let Some(clock) = inner.clock.as_mut() {
                clock.set_state(ClockState::Underrun);
            }
            let generation = inner.generation;
            inner.push_event(SessionEvent::Error {
                generation,
                error: EngineError::SinkDisconnected,
            });
            inner.transition_to(PlaybackState::Interrupted);
        }
        self.shared.condvar.notify_all();
        Ok(())
    }

    /// Create a new idle session using default [`SessionLimits`] and a fresh [`NullSink`].
    pub fn with_defaults() -> Self {
        Self::new(SessionLimits::default(), NullSink::new())
            .expect("default SessionLimits are valid")
    }

    /// Return a cloneable handle to the session's [`NullSink`].
    pub fn sink(&self) -> NullSink {
        self.shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sink
            .clone()
    }

    /// Capture an immutable point-in-time snapshot of the session state.
    pub fn snapshot(&self) -> SessionSnapshot {
        self.shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot()
    }

    /// Drain all currently queued events in FIFO order.
    pub fn poll_events(&self) -> Vec<SessionEvent> {
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.events.drain_all()
    }

    /// Drain up to `max_events` currently queued events in FIFO order.
    pub fn poll_events_up_to(&self, max_events: usize) -> Vec<SessionEvent> {
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.events.drain_up_to(max_events)
    }

    /// Open a local filesystem path with an inferred advisory extension hint.
    pub fn open_path(&self, path: impl AsRef<Path>) -> Result<RequestId, EngineError> {
        let path_ref = path.as_ref();
        let hint = path_ref
            .extension()
            .and_then(|ext| ext.to_str())
            .map_or_else(SourceHint::new, |ext| SourceHint::new().with_extension(ext));
        self.open(MediaInput::from_path(path_ref), hint)
    }

    /// Asynchronously open or replace the session's media source.
    ///
    /// Cancels any previous in-flight open/seek, increments generation, clears stale PCM,
    /// transitions to [`PlaybackState::Opening`], and dispatches the open job to the worker.
    pub fn open(&self, input: MediaInput, hint: SourceHint) -> Result<RequestId, EngineError> {
        let mut worker = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.state == PlaybackState::Closed {
            return Err(EngineError::Closed);
        }
        inner.require_events(
            PlaybackState::Opening,
            usize::from(inner.in_flight.is_some()),
        )?;

        inner.cancel_in_flight();
        let next_gen = inner.generation.next()?;
        let source_id = inner.allocate_source_id()?;
        let request_id = inner.allocate_request_id()?;

        inner.generation = next_gen;
        self.shared
            .active_generation
            .store(next_gen.get(), Ordering::Release);
        inner.retire_output()?;
        inner.source_id = Some(source_id);
        inner.summary = None;
        inner.selected_track = None;
        inner.format = None;
        inner.segment = None;
        inner.clock = None;
        inner.clear_pcm_queue();
        inner.resume_after_seek = false;
        inner.resume_after_interrupt = false;
        inner.last_error = None;
        inner.transition_to(PlaybackState::Opening);

        let options = OpenOptions {
            source_id,
            hint,
            limits: inner.limits.decode,
        };
        inner.in_flight = Some(InFlightRequest {
            generation: next_gen,
            request_id,
            kind: CommandKind::Open,
        });
        inner.pending_job = Some(WorkerJob::Open {
            generation: next_gen,
            request_id,
            input,
            options,
        });
        drop(inner);

        if !worker.is_running() {
            *worker = WorkerHandle::spawn(self.shared.clone());
        }
        self.shared.condvar.notify_all();
        Ok(request_id)
    }

    /// Validate and select an audio track from the opened source's probed track table.
    pub fn select_track(&self, track_id: TrackId) -> Result<RequestId, EngineError> {
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        match inner.state {
            PlaybackState::Closed => return Err(EngineError::Closed),
            PlaybackState::Ready
            | PlaybackState::Buffering
            | PlaybackState::Playing
            | PlaybackState::Paused
            | PlaybackState::Seeking
            | PlaybackState::Ended
            | PlaybackState::Interrupted => {}
            other => {
                return Err(EngineError::InvalidState {
                    state: other,
                    operation: "select_track",
                });
            }
        }
        inner.require_events(inner.state, 1)?;
        let summary = inner.summary.as_ref().ok_or(EngineError::InvalidState {
            state: inner.state,
            operation: "select_track",
        })?;
        let Some(desc) = summary
            .tracks
            .iter()
            .find(|t| t.track.id == track_id)
            .copied()
        else {
            return Err(EngineError::TrackNotFound(track_id));
        };
        if let CapabilityAvailability::Unavailable(reason) = desc.availability {
            return Err(EngineError::TrackUnavailable { track_id, reason });
        }
        if summary.selected_track != track_id {
            return Err(EngineError::TrackUnavailable {
                track_id,
                reason: mediafacet_decode::UnavailableReason::UnsupportedCombination,
            });
        }

        let request_id = inner.allocate_request_id()?;
        inner.selected_track = Some(desc);
        inner.push_event(SessionEvent::CommandFinished {
            request_id,
            kind: CommandKind::SelectTrack,
            outcome: CommandOutcome::Completed,
        });
        Ok(request_id)
    }

    /// Start or resume playback.
    ///
    /// Transitions `Ready`/`Paused` to `Buffering` (when the PCM queue is empty and not at EOF)
    /// or `Playing` (when PCM is already queued). Calling `play` during `Seeking` requests
    /// playback once the seek settles.
    pub fn play(&self) -> Result<RequestId, EngineError> {
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.state == PlaybackState::Closed {
            return Err(EngineError::Closed);
        }
        if inner.transport.is_some() && !inner.output_connected() {
            return Err(EngineError::SinkDisconnected);
        }
        let next = match inner.state {
            PlaybackState::Ready | PlaybackState::Paused => inner.resume_state(),
            state => state,
        };
        inner.require_events(next, 1)?;

        match inner.state {
            PlaybackState::Ready | PlaybackState::Paused => {
                if let Some(clock) = inner.clock.as_mut() {
                    clock.set_state(ClockState::Running);
                }
                inner.transition_to(next);
                inner.finish_if_drained();
            }
            PlaybackState::Buffering | PlaybackState::Playing => {}
            PlaybackState::Seeking => {
                inner.resume_after_seek = true;
            }
            other => {
                return Err(EngineError::InvalidState {
                    state: other,
                    operation: "play",
                });
            }
        }

        let request_id = inner.allocate_request_id()?;
        inner.push_event(SessionEvent::CommandFinished {
            request_id,
            kind: CommandKind::Play,
            outcome: CommandOutcome::Completed,
        });
        self.shared.condvar.notify_all();
        Ok(request_id)
    }

    /// Pause playback without discarding buffered PCM or moving the cursor.
    ///
    /// Calling `pause` during `Seeking` ensures the pending seek settles in [`PlaybackState::Paused`].
    pub fn pause(&self) -> Result<RequestId, EngineError> {
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.state == PlaybackState::Closed {
            return Err(EngineError::Closed);
        }
        let next = match inner.state {
            PlaybackState::Playing | PlaybackState::Buffering | PlaybackState::Ready => {
                PlaybackState::Paused
            }
            state => state,
        };
        inner.require_events(next, 1)?;

        match inner.state {
            PlaybackState::Playing | PlaybackState::Buffering | PlaybackState::Ready => {
                if let Some(writer) = &mut inner.transport {
                    writer.set_running(false);
                    inner.collect_output()?;
                }
                if let Some(clock) = inner.clock.as_mut() {
                    clock.set_state(ClockState::Paused);
                }
                inner.transition_to(PlaybackState::Paused);
            }
            PlaybackState::Paused => {}
            PlaybackState::Seeking => {
                inner.resume_after_seek = false;
                if let Some(clock) = inner.clock.as_mut() {
                    clock.set_state(ClockState::Paused);
                }
            }
            other => {
                return Err(EngineError::InvalidState {
                    state: other,
                    operation: "pause",
                });
            }
        }

        let request_id = inner.allocate_request_id()?;
        inner.push_event(SessionEvent::CommandFinished {
            request_id,
            kind: CommandKind::Pause,
            outcome: CommandOutcome::Completed,
        });
        self.shared.condvar.notify_all();
        Ok(request_id)
    }

    /// Asynchronously seek to `target`.
    ///
    /// Immediately supersedes any earlier in-flight seek, increments generation, re-anchors the
    /// clock to `target`, clears stale queued PCM, and preserves paused intent (`pause-then-seek`).
    pub fn seek(&self, target: MediaTime) -> Result<RequestId, EngineError> {
        self.dispatch_seek(target, CommandKind::Seek, None)
    }

    /// Set or clear an active half-open playback [`Segment`] `[start, end)`.
    ///
    /// Setting `Some(segment)` verifies that `segment` matches the active track, installs the
    /// exact half-open frame bounds, and seeks to `segment.start()` while preserving paused vs
    /// playing intent. Passing `None` clears the segment bounds and re-anchors at the current position.
    pub fn set_segment(&self, segment: Option<Segment>) -> Result<RequestId, EngineError> {
        let target = {
            let inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            match inner.state {
                PlaybackState::Closed => return Err(EngineError::Closed),
                PlaybackState::Ready
                | PlaybackState::Buffering
                | PlaybackState::Playing
                | PlaybackState::Paused
                | PlaybackState::Seeking
                | PlaybackState::Ended => {}
                other => {
                    return Err(EngineError::InvalidState {
                        state: other,
                        operation: "set_segment",
                    });
                }
            }
            let selected = inner.selected_track.ok_or(EngineError::InvalidState {
                state: inner.state,
                operation: "set_segment",
            })?;
            match segment {
                Some(seg) => {
                    if seg.track() != selected.track {
                        return Err(EngineError::WrongTrack);
                    }
                    seg.start()
                }
                None => inner
                    .clock
                    .as_ref()
                    .map(|c| c.snapshot().position())
                    .ok_or(EngineError::InvalidState {
                        state: inner.state,
                        operation: "set_segment",
                    })?,
            }
        };
        self.dispatch_seek(target, CommandKind::SetSegment, Some(segment))
    }

    fn dispatch_seek(
        &self,
        target: MediaTime,
        kind: CommandKind,
        segment_update: Option<Option<Segment>>,
    ) -> Result<RequestId, EngineError> {
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        match inner.state {
            PlaybackState::Closed => return Err(EngineError::Closed),
            PlaybackState::Ready
            | PlaybackState::Buffering
            | PlaybackState::Playing
            | PlaybackState::Paused
            | PlaybackState::Seeking
            | PlaybackState::Ended => {}
            other => {
                return Err(EngineError::InvalidState {
                    state: other,
                    operation: if kind == CommandKind::SetSegment {
                        "set_segment"
                    } else {
                        "seek"
                    },
                });
            }
        }

        let selected = inner.selected_track.ok_or(EngineError::InvalidState {
            state: inner.state,
            operation: "seek",
        })?;
        let format = inner.format.ok_or(EngineError::InvalidState {
            state: inner.state,
            operation: "seek",
        })?;

        let effective_segment = segment_update.unwrap_or(inner.segment);
        if let Some(dur) = selected.track.duration
            && target > dur
        {
            return Err(EngineError::OutOfBounds);
        }
        if let Some(seg) = effective_segment {
            if seg.track() != selected.track {
                return Err(EngineError::WrongTrack);
            }
            if target < seg.start() || target > seg.end() {
                return Err(EngineError::OutOfBounds);
            }
        }

        inner.require_events(
            PlaybackState::Seeking,
            usize::from(inner.in_flight.is_some()),
        )?;

        let (seg_start_frame, seg_end_frame) = match effective_segment {
            Some(seg) => (
                Some(
                    seg.start()
                        .to_frames(format.sample_rate, Rounding::Ceil)?
                        .get(),
                ),
                Some(
                    seg.end()
                        .to_frames(format.sample_rate, Rounding::Ceil)?
                        .get(),
                ),
            ),
            None => (None, None),
        };

        let resume_after = match inner.state {
            PlaybackState::Playing | PlaybackState::Buffering => true,
            PlaybackState::Seeking => inner.resume_after_seek,
            PlaybackState::Ready | PlaybackState::Paused | PlaybackState::Ended => false,
            _ => false,
        };

        let cur_state = inner.state;
        let clock = inner.clock.as_mut().ok_or(EngineError::InvalidState {
            state: cur_state,
            operation: "seek",
        })?;
        let new_key = clock.seek(target)?;
        clock.set_state(ClockState::Paused);

        inner.cancel_in_flight();
        inner.segment = effective_segment;
        inner.generation = new_key.generation;
        self.shared
            .active_generation
            .store(new_key.generation.get(), Ordering::Release);
        inner.retire_output()?;
        inner.clear_pcm_queue();
        inner.resume_after_seek = resume_after;
        inner.last_error = None;
        inner.transition_to(PlaybackState::Seeking);

        let request_id = inner.allocate_request_id()?;
        inner.in_flight = Some(InFlightRequest {
            generation: new_key.generation,
            request_id,
            kind,
        });
        inner.pending_job = Some(WorkerJob::Seek {
            generation: new_key.generation,
            request_id,
            kind,
            target,
            segment_start_frame: seg_start_frame,
            segment_end_frame: seg_end_frame,
        });

        self.shared.condvar.notify_all();
        Ok(request_id)
    }

    /// Set application-side linear gain in `0.0..=1.0`.
    ///
    /// Rejects `NaN`, infinities, and out-of-range values with [`EngineError::InvalidVolume`].
    /// Never modifies OS or hardware master volume.
    pub fn set_volume(&self, volume: f32) -> Result<RequestId, EngineError> {
        if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
            return Err(EngineError::InvalidVolume);
        }
        let normalized = if volume == 0.0 { 0.0 } else { volume };
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.state == PlaybackState::Closed {
            return Err(EngineError::Closed);
        }
        inner.require_events(inner.state, 1)?;
        if let Some(writer) = &mut inner.transport {
            writer.set_volume(normalized)?;
        }
        inner.volume = normalized;
        let request_id = inner.allocate_request_id()?;
        inner.push_event(SessionEvent::CommandFinished {
            request_id,
            kind: CommandKind::SetVolume,
            outcome: CommandOutcome::Completed,
        });
        Ok(request_id)
    }

    /// Stop playback, cancel active work, join and terminate the background worker, and return
    /// to [`PlaybackState::Idle`].
    pub fn stop(&self) -> Result<RequestId, EngineError> {
        let mut worker = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.state == PlaybackState::Closed {
                return Err(EngineError::Closed);
            }
            inner.require_events(
                PlaybackState::Idle,
                1 + usize::from(inner.in_flight.is_some()),
            )?;
            inner.cancel_in_flight();
            let next_gen = inner.generation.next()?;
            inner.generation = next_gen;
            self.shared
                .active_generation
                .store(next_gen.get(), Ordering::Release);
            inner.retire_output()?;
            inner.pending_job = None;
            inner.stopping = true;
            self.shared.condvar.notify_all();
        }

        worker.join()?;

        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.stopping = false;
        inner.worker_alive = false;
        inner.source_id = None;
        inner.summary = None;
        inner.selected_track = None;
        inner.format = None;
        inner.segment = None;
        inner.clock = None;
        inner.clear_pcm_queue();
        inner.resume_after_seek = false;
        inner.resume_after_interrupt = false;
        inner.last_error = None;
        inner.transition_to(PlaybackState::Idle);

        let request_id = inner.allocate_request_id()?;
        inner.push_event(SessionEvent::CommandFinished {
            request_id,
            kind: CommandKind::Stop,
            outcome: CommandOutcome::Completed,
        });
        self.shared.condvar.notify_all();
        Ok(request_id)
    }

    /// Permanently close the session, join and terminate any worker thread, and transition to
    /// [`PlaybackState::Closed`].
    pub fn close(&self) -> Result<RequestId, EngineError> {
        let mut worker = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.state == PlaybackState::Closed {
                return Err(EngineError::Closed);
            }
            inner.require_events(
                PlaybackState::Closed,
                1 + usize::from(inner.in_flight.is_some()),
            )?;
            inner.cancel_in_flight();
            let next_gen = inner.generation.next()?;
            inner.generation = next_gen;
            self.shared
                .active_generation
                .store(next_gen.get(), Ordering::Release);
            inner.retire_output()?;
            inner.pending_job = None;
            inner.stopping = true;
            self.shared.condvar.notify_all();
        }

        worker.join()?;

        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.worker_alive = false;
        inner.source_id = None;
        inner.summary = None;
        inner.selected_track = None;
        inner.format = None;
        inner.segment = None;
        inner.clock = None;
        inner.clear_pcm_queue();
        inner.resume_after_seek = false;
        inner.resume_after_interrupt = false;
        inner.last_error = None;
        inner.transition_to(PlaybackState::Closed);

        let request_id = inner.allocate_request_id()?;
        inner.push_event(SessionEvent::CommandFinished {
            request_id,
            kind: CommandKind::Close,
            outcome: CommandOutcome::Completed,
        });
        self.shared.condvar.notify_all();
        Ok(request_id)
    }

    /// Recover from [`PlaybackState::Interrupted`] after the sink has reconnected.
    pub fn recover_sink(&self) -> Result<RequestId, EngineError> {
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.state == PlaybackState::Closed {
            return Err(EngineError::Closed);
        }
        if inner.state != PlaybackState::Interrupted {
            return Err(EngineError::InvalidState {
                state: inner.state,
                operation: "recover_sink",
            });
        }
        if !inner.output_connected() {
            return Err(EngineError::SinkDisconnected);
        }
        let next = if inner.resume_after_interrupt {
            inner.resume_state()
        } else {
            PlaybackState::Paused
        };
        inner.require_events(next, 1)?;

        inner.last_error = None;
        if let Some(clock) = inner.clock.as_mut() {
            clock.set_state(if next == PlaybackState::Paused {
                ClockState::Paused
            } else {
                ClockState::Running
            });
        }
        inner.transition_to(next);
        inner.finish_if_drained();
        inner.resume_after_interrupt = false;

        let request_id = inner.allocate_request_id()?;
        inner.push_event(SessionEvent::CommandFinished {
            request_id,
            kind: CommandKind::RecoverSink,
            outcome: CommandOutcome::Completed,
        });
        self.shared.condvar.notify_all();
        Ok(request_id)
    }

    /// Wait deterministically (via `Condvar`, never sleeping) until any pending `Open`, `Seek`,
    /// or `Buffering` transition settles, returning the resulting [`SessionSnapshot`].
    pub fn wait_settled(&self) -> SessionSnapshot {
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        while inner.pending_job.is_some()
            || matches!(
                inner.state,
                PlaybackState::Opening | PlaybackState::Seeking | PlaybackState::Buffering
            )
        {
            inner = self
                .shared
                .condvar
                .wait(inner)
                .unwrap_or_else(|e| e.into_inner());
        }
        inner.snapshot()
    }

    /// Wait deterministically until at least `min_frames` are queued in the PCM buffer,
    /// the buffer target is full, decoder EOF is reached, or playback leaves
    /// `Buffering`/`Playing`.
    pub fn wait_for_buffered_frames(&self, min_frames: usize) -> SessionSnapshot {
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        // The callback never wakes a condvar. Control may observe a pull
        // before the next presentation report and request an early refill.
        if inner.transport.is_some() {
            self.shared.condvar.notify_all();
        }
        while inner
            .transport
            .as_ref()
            .map_or(inner.queued_frames, |t| t.stats().queued_frames)
            < min_frames
            && !inner.stopping
            && !inner.decoder_eof
            && matches!(
                inner.state,
                PlaybackState::Buffering | PlaybackState::Playing
            )
            && inner.free_pcm_frames() > 0
        {
            inner = self
                .shared
                .condvar
                .wait(inner)
                .unwrap_or_else(|e| e.into_inner());
        }
        inner.snapshot()
    }

    /// Submit up to `max_frames` of buffered PCM to [`NullSink`], applying linear application
    /// gain and advancing the [`mediafacet_core::clock::FakeClock`] `Submitted` cursor.
    ///
    /// Does **not** advance the `Presented` cursor; call [`Self::report_presented`] separately
    /// to simulate presentation latency and EOF drain, or use [`Self::advance_frames`] for
    /// single-step headless simulation.
    pub fn submit_to_sink(&self, max_frames: usize) -> Result<usize, EngineError> {
        if max_frames == 0 {
            return Ok(0);
        }
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.state == PlaybackState::Closed {
            return Err(EngineError::Closed);
        }
        if inner.stopping {
            return Err(EngineError::Timeline(TimelineError::StaleGeneration));
        }
        if inner.transport.is_some() || inner.state != PlaybackState::Playing {
            return Err(EngineError::InvalidState {
                state: inner.state,
                operation: "submit_to_sink",
            });
        }

        let mut remaining = max_frames;
        let mut total_submitted = 0usize;
        let volume = inner.volume;
        let active_gen = inner.generation;

        while remaining > 0 {
            let Some(front) = inner.pcm_queue.front() else {
                break;
            };
            if front.generation != active_gen {
                if let Some(stale) = inner.pcm_queue.pop_front() {
                    inner.queued_frames =
                        inner.queued_frames.saturating_sub(stale.remaining_frames());
                    inner.queued_bytes = inner.queued_bytes.saturating_sub(stale.remaining_bytes());
                    inner.discarded_stale_blocks = inner.discarded_stale_blocks.saturating_add(1);
                }
                continue;
            }

            let (start_time, end_time, raw_slice, take) = front.peek_frames(remaining)?;
            let sample_rate = front.sample_rate;
            let channels = front.channels;
            let mut scaled = Vec::with_capacity(raw_slice.len());
            if volume == 0.0 {
                scaled.resize(raw_slice.len(), 0.0_f32);
            } else if (volume - 1.0).abs() == 0.0 {
                scaled.extend_from_slice(raw_slice);
            } else {
                for &sample in raw_slice {
                    scaled.push(sample * volume);
                }
            }

            match inner
                .sink
                .write_block(active_gen, start_time, sample_rate, channels, &scaled)
            {
                Ok(written) => {
                    let bytes_consumed =
                        written * usize::from(channels) * std::mem::size_of::<f32>();
                    if let Some(front_mut) = inner.pcm_queue.front_mut() {
                        front_mut.advance(written);
                        if front_mut.remaining_frames() == 0 {
                            inner.pcm_queue.pop_front();
                        }
                    }
                    inner.queued_frames = inner.queued_frames.saturating_sub(written);
                    inner.queued_bytes = inner.queued_bytes.saturating_sub(bytes_consumed);
                    total_submitted += written;
                    remaining -= written;

                    if let Some(clock) = inner.clock.as_mut() {
                        let key = clock.snapshot().key;
                        clock.report(key, Progress::Submitted(end_time))?;
                    }
                    let _ = take;
                }
                Err(EngineError::SinkDisconnected) => {
                    inner.require_events(PlaybackState::Interrupted, 1)?;
                    inner.resume_after_interrupt = true;
                    inner.last_error = Some(EngineError::SinkDisconnected);
                    if let Some(clock) = inner.clock.as_mut() {
                        clock.set_state(ClockState::Underrun);
                    }
                    inner.push_event(SessionEvent::Error {
                        generation: active_gen,
                        error: EngineError::SinkDisconnected,
                    });
                    inner.transition_to(PlaybackState::Interrupted);
                    self.shared.condvar.notify_all();
                    return Err(EngineError::SinkDisconnected);
                }
                Err(err) => return Err(err),
            }
        }

        if total_submitted > 0 {
            self.shared.condvar.notify_all();
        }
        Ok(total_submitted)
    }

    /// Feed a presentation clock report into the session's [`mediafacet_core::clock::FakeClock`].
    ///
    /// Stale-generation or wrong-track reports are rejected without changing playback state
    /// and increment [`SessionSnapshot::rejected_stale_reports`]. When all decoded PCM up to
    /// natural EOF or segment end has been submitted and presented, transitions `Playing -> Ended`.
    pub fn report_presented(
        &self,
        key: ClockKey,
        ticks: i64,
        base: TimeBase,
        confidence: Confidence,
    ) -> Result<(), EngineError> {
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.state == PlaybackState::Closed {
            return Err(EngineError::Closed);
        }
        if inner.stopping {
            return Err(EngineError::Timeline(TimelineError::StaleGeneration));
        }
        if inner
            .clock
            .as_ref()
            .is_some_and(|c| c.snapshot().key == key)
        {
            inner.collect_output()?;
        }
        let Some(clock) = inner.clock.as_mut() else {
            inner.rejected_stale_reports = inner.rejected_stale_reports.saturating_add(1);
            return Err(EngineError::Timeline(TimelineError::StaleGeneration));
        };

        if let Err(err) = clock.report(
            key,
            Progress::Presented {
                ticks,
                base,
                confidence,
            },
        ) {
            if matches!(
                err,
                TimelineError::StaleGeneration | TimelineError::WrongTrack
            ) {
                inner.rejected_stale_reports = inner.rejected_stale_reports.saturating_add(1);
            }
            return Err(EngineError::Timeline(err));
        }

        let snap = clock.snapshot();
        let pos = snap.position();
        if let Some(writer) = &mut inner.transport {
            let rate = writer.geometry().format.sample_rate;
            let start = snap.anchor.to_frames(rate, Rounding::Ceil)?.get();
            let consumed = pos
                .to_frames(rate, Rounding::Floor)?
                .get()
                .saturating_sub(start)
                .max(0);
            writer.confirm_presented(key.generation, consumed as u64)?;
            self.shared.condvar.notify_all();
        }
        let buffered = inner.queued_frames;
        let gen_id = inner.generation;
        inner.push_event(SessionEvent::Progress {
            generation: gen_id,
            position: pos,
            buffered_frames: buffered,
        });

        inner.finish_if_drained();
        if inner.state == PlaybackState::Ended {
            self.shared.condvar.notify_all();
        }
        Ok(())
    }

    /// Deterministically submit up to `max_frames` to [`NullSink`] and immediately confirm exact
    /// presentation at the resulting `Submitted` cursor.
    ///
    /// Useful for headless CLI simulation and tests stepping playback through the complete
    /// `submit_to_sink` + `report_presented` + EOF drain pipeline.
    pub fn advance_frames(&self, max_frames: usize) -> Result<usize, EngineError> {
        let _ = self.wait_for_buffered_frames(1);
        let snap = self.snapshot();
        if snap.state != PlaybackState::Playing {
            return Ok(0);
        }
        let submitted = self.submit_to_sink(max_frames)?;
        if submitted > 0 {
            let after = self.snapshot();
            if let (Some(clock), Some(fmt)) = (after.clock, after.format) {
                let rate = fmt.sample_rate;
                let ticks = clock.submitted.to_frames(rate, Rounding::Floor)?.get();
                let base = TimeBase::from_rate(rate)?;
                self.report_presented(clock.key, ticks, base, Confidence::Exact)?;
            }
        }
        Ok(submitted)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Ok(mut worker) = self.worker.lock() {
            {
                let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.stopping = true;
                if let Some(writer) = &mut inner.transport {
                    writer.set_running(false);
                }
                if let Ok(next_gen) = inner.generation.next() {
                    inner.generation = next_gen;
                    self.shared
                        .active_generation
                        .store(next_gen.get(), Ordering::Release);
                }
                inner.pending_job = None;
                self.shared.condvar.notify_all();
            }
            let _ = worker.join();
        }
    }
}

/// Helper to convert an exact frame count and sample rate into [`MediaTime`].
pub fn frames_to_media_time(frames: i64, sample_rate: u32) -> Result<MediaTime, EngineError> {
    Ok(FrameCount::new(frames)?.at_rate(sample_rate)?)
}
