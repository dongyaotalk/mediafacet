//! Background open/seek/decode worker with monotonic generation cancellation and
//! exact post-seek prefix trimming and half-open segment clamping.
//!
//! The single-slot latest-job worker, atomic generation cancellation checkpoints,
//! mutex-guarded generation commit gate, and stop/join lifecycle in this module are
//! adapted from Sonic853/TTPlayer `672790f47ef6803ca4298307530e37f1ca2ca88c`,
//! `src/playlist/playback_order.cpp:25-27, 67-166` (`RandomPlaybackOrder::State`).
//! Copyright (c) 2026 Sonic853. MIT, see `LICENSES/TTPlayer-MIT.txt`.

use crate::{
    BoundedEventQueue, CommandKind, CommandOutcome, EngineError, NullSink, OutputMode,
    PlaybackState, RequestId, SessionEvent, SessionId, SessionLimits, SessionSnapshot,
};
use mediafacet_core::clock::{ClockKey, ClockState, FakeClock, Progress};
use mediafacet_core::segment::{Generation, Segment, SourceId};
use mediafacet_core::time::{FrameCount, MediaTime, Rounding};
use mediafacet_decode::{AudioFormat, BoundedDecoder, OpenOptions, ProbeSummary, TrackDescriptor};
use std::collections::VecDeque;
use std::fmt;
use std::fs::File;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

/// Seekable byte source owned exclusively by the decode worker thread.
pub trait SeekableMedia: Read + Seek + Send + Sync + 'static {}

impl<T: Read + Seek + Send + Sync + 'static> SeekableMedia for T {}

/// Media source passed into [`Session::open`](crate::Session::open).
///
/// The input moves into the decode worker thread; no temporary decoder borrow is ever
/// shared across threads.
pub enum MediaInput {
    /// Local filesystem path opened on the worker thread.
    Path(PathBuf),
    /// In-memory encoded container bytes.
    Bytes(Arc<[u8]>),
    /// Caller-provided seekable reader (useful for fault injection and barrier tests).
    Reader(Box<dyn SeekableMedia>),
}

impl MediaInput {
    /// Create a [`MediaInput::Path`] from any path-like value.
    pub fn from_path(path: impl AsRef<Path>) -> Self {
        Self::Path(path.as_ref().to_path_buf())
    }

    /// Create a [`MediaInput::Bytes`] from an owned byte vector.
    pub fn from_bytes(bytes: impl Into<Arc<[u8]>>) -> Self {
        Self::Bytes(bytes.into())
    }

    /// Create a [`MediaInput::Reader`] from any `Read + Seek + Send + Sync + 'static` source.
    pub fn from_reader<R: SeekableMedia>(reader: R) -> Self {
        Self::Reader(Box::new(reader))
    }
}

impl fmt::Debug for MediaInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Path(path) => f.debug_tuple("Path").field(path).finish(),
            Self::Bytes(bytes) => f.debug_tuple("Bytes").field(&bytes.len()).finish(),
            Self::Reader(_) => f.write_str("Reader(..)"),
        }
    }
}

struct BoxedMediaReader(Box<dyn SeekableMedia>);

impl Read for BoxedMediaReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Seek for BoxedMediaReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.0.seek(pos)
    }
}

pub(crate) struct QueuedBlock {
    pub(crate) generation: Generation,
    pub(crate) start_frame: i64,
    pub(crate) sample_rate: u32,
    pub(crate) channels: u8,
    pub(crate) samples: Vec<f32>,
    pub(crate) frame_offset: usize,
    pub(crate) total_frames: usize,
}

impl QueuedBlock {
    pub(crate) fn remaining_frames(&self) -> usize {
        self.total_frames.saturating_sub(self.frame_offset)
    }

    pub(crate) fn remaining_bytes(&self) -> usize {
        self.remaining_frames() * usize::from(self.channels) * std::mem::size_of::<f32>()
    }

    pub(crate) fn peek_frames(
        &self,
        max_frames: usize,
    ) -> Result<(MediaTime, MediaTime, &[f32], usize), EngineError> {
        let take = self.remaining_frames().min(max_frames);
        let ch = usize::from(self.channels);
        let start_frame = self
            .start_frame
            .checked_add(i64::try_from(self.frame_offset).map_err(|_| EngineError::Overflow)?)
            .ok_or(EngineError::Overflow)?;
        let end_frame = start_frame
            .checked_add(i64::try_from(take).map_err(|_| EngineError::Overflow)?)
            .ok_or(EngineError::Overflow)?;
        let start_time = FrameCount::new(start_frame)?.at_rate(self.sample_rate)?;
        let end_time = FrameCount::new(end_frame)?.at_rate(self.sample_rate)?;
        let slice = &self.samples[self.frame_offset * ch..(self.frame_offset + take) * ch];
        Ok((start_time, end_time, slice, take))
    }

    pub(crate) fn advance(&mut self, frames: usize) {
        self.frame_offset = (self.frame_offset + frames).min(self.total_frames);
    }
}

pub(crate) enum WorkerJob {
    Open {
        generation: Generation,
        request_id: RequestId,
        input: MediaInput,
        options: OpenOptions,
    },
    Seek {
        generation: Generation,
        request_id: RequestId,
        kind: CommandKind,
        target: MediaTime,
        segment_start_frame: Option<i64>,
        segment_end_frame: Option<i64>,
    },
}

pub(crate) struct InFlightRequest {
    pub(crate) generation: Generation,
    pub(crate) request_id: RequestId,
    pub(crate) kind: CommandKind,
}

pub(crate) struct SessionInner {
    pub(crate) session_id: SessionId,
    pub(crate) limits: SessionLimits,
    pub(crate) sink: NullSink,
    pub(crate) transport: Option<crate::transport::Producer>,
    pub(crate) state: PlaybackState,
    pub(crate) generation: Generation,
    pub(crate) next_request_id: u64,
    pub(crate) next_source_id: u64,
    pub(crate) source_id: Option<SourceId>,
    pub(crate) summary: Option<ProbeSummary>,
    pub(crate) selected_track: Option<TrackDescriptor>,
    pub(crate) format: Option<AudioFormat>,
    pub(crate) segment: Option<Segment>,
    pub(crate) volume: f32,
    pub(crate) clock: Option<FakeClock>,
    pub(crate) pcm_queue: VecDeque<QueuedBlock>,
    pub(crate) queued_frames: usize,
    pub(crate) queued_bytes: usize,
    pub(crate) peak_queued_frames: usize,
    pub(crate) peak_queued_bytes: usize,
    pub(crate) decoder_eof: bool,
    pub(crate) resume_after_seek: bool,
    pub(crate) resume_after_interrupt: bool,
    pub(crate) stopping: bool,
    pub(crate) worker_alive: bool,
    pub(crate) pending_job: Option<WorkerJob>,
    pub(crate) in_flight: Option<InFlightRequest>,
    pub(crate) events: BoundedEventQueue,
    pub(crate) discarded_prefix_frames: u64,
    pub(crate) discarded_stale_blocks: u64,
    pub(crate) rejected_stale_reports: u64,
    pub(crate) last_error: Option<EngineError>,
}

impl SessionInner {
    pub(crate) fn allocate_request_id(&mut self) -> Result<RequestId, EngineError> {
        let id = RequestId::new(self.next_request_id)?;
        self.next_request_id = self
            .next_request_id
            .checked_add(1)
            .ok_or(EngineError::Overflow)?;
        Ok(id)
    }

    pub(crate) fn allocate_source_id(&mut self) -> Result<SourceId, EngineError> {
        let id = SourceId::new(self.next_source_id)?;
        self.next_source_id = self
            .next_source_id
            .checked_add(1)
            .ok_or(EngineError::Overflow)?;
        Ok(id)
    }

    /// Called under the session mutex, which serializes control with publication.
    pub(crate) fn retire_output(&mut self) -> Result<(), EngineError> {
        if let Some(writer) = &mut self.transport {
            writer.reset(self.generation)?;
        }
        Ok(())
    }

    pub(crate) fn output_connected(&self) -> bool {
        self.transport
            .as_ref()
            .map_or_else(|| self.sink.is_connected(), |t| t.stats().connected)
    }

    /// Collect the callback's cursor off RT. Its clock is anchored at the
    /// first whole source frame at or after the requested position.
    pub(crate) fn collect_output(
        &mut self,
    ) -> Result<Option<crate::transport::TransportStats>, EngineError> {
        let Some(writer) = &self.transport else {
            return Ok(None);
        };
        let stats = writer.stats();
        self.queued_frames = stats.queued_frames;
        self.queued_bytes =
            stats.queued_frames * usize::from(stats.geometry.format.channels) * size_of::<f32>();
        if let Some(clock) = self.clock.as_mut()
            && stats.submitted != 0
            && clock.snapshot().state == ClockState::Running
        {
            let snap = clock.snapshot();
            let rate = stats.geometry.format.sample_rate;
            let start = snap.anchor.to_frames(rate, Rounding::Ceil)?.get();
            let end = start
                .checked_add(i64::try_from(stats.submitted).map_err(|_| EngineError::Overflow)?)
                .ok_or(EngineError::Overflow)?;
            clock.report(
                snap.key,
                Progress::Submitted(FrameCount::new(end)?.at_rate(rate)?),
            )?;
        }
        Ok(Some(stats))
    }

    fn mark_eof(&mut self) {
        self.decoder_eof = true;
        if let Some(writer) = &mut self.transport {
            writer
                .end_input(self.generation)
                .expect("current worker generation");
        }
        self.finish_if_drained();
    }

    pub(crate) fn clear_pcm_queue(&mut self) {
        self.pcm_queue.clear();
        self.queued_frames = 0;
        self.queued_bytes = 0;
        self.decoder_eof = false;
    }

    pub(crate) fn free_pcm_frames(&self) -> usize {
        let Some(fmt) = self.format else {
            return 0;
        };
        if let Some(writer) = &self.transport {
            let stats = writer.stats();
            return writer
                .free_frames()
                .min(stats.geometry.prefill.saturating_sub(stats.queued_frames));
        }
        self.limits
            .target_buffer_frames(fmt.sample_rate, fmt.channels)
            .saturating_sub(self.queued_frames)
    }

    /// EOF and final presentation can arrive in either order. An empty
    /// generation (seek to end) has no presentation callback to wait for.
    pub(crate) fn finish_if_drained(&mut self) {
        if !self.decoder_eof
            || self.queued_frames != 0
            || !matches!(
                self.state,
                PlaybackState::Buffering | PlaybackState::Playing
            )
        {
            return;
        }
        let Some(clock) = self.clock.as_mut() else {
            return;
        };
        let snap = clock.snapshot();
        if snap.submitted != snap.decoded || snap.position() != snap.decoded {
            return;
        }
        clock.set_state(ClockState::Paused);
        self.transition_to(PlaybackState::Ended);
        self.push_event(SessionEvent::EndOfStream {
            generation: self.generation,
            position: snap.position(),
        });
    }

    pub(crate) fn resume_state(&self) -> PlaybackState {
        if self.queued_frames > 0 || self.decoder_eof {
            PlaybackState::Playing
        } else {
            PlaybackState::Buffering
        }
    }

    /// Check under the session lock, before accepting a command. Leave room for
    /// every event the worker can still produce without another control call.
    pub(crate) fn require_events(
        &self,
        next: PlaybackState,
        immediate: usize,
    ) -> Result<(), EngineError> {
        if self.stopping {
            return Err(EngineError::InvalidState {
                state: self.state,
                operation: "command during worker shutdown",
            });
        }
        let asynchronous = match next {
            // Error, Failed, CommandFinished.
            PlaybackState::Opening => 3,
            // Buffering, CommandFinished, Playing, then EOF or error + state.
            PlaybackState::Seeking => 5,
            PlaybackState::Buffering => 3,
            // An in-flight decode may still fail after pause or disconnect.
            PlaybackState::Playing | PlaybackState::Paused | PlaybackState::Interrupted => 2,
            _ => 0,
        };
        let needed = immediate + usize::from(self.state != next) + asynchronous;
        if !self.events.can_accept_terminal(needed) {
            return Err(EngineError::EventQueueFull {
                capacity: self.events.capacity(),
            });
        }
        Ok(())
    }

    pub(crate) fn push_event(&mut self, event: SessionEvent) {
        self.events
            .push(event)
            .expect("event capacity reserved under the session lock");
    }

    pub(crate) fn transition_to(&mut self, next: PlaybackState) {
        let prev = self.state;
        if prev != next {
            if let Some(writer) = &mut self.transport {
                writer.set_running(matches!(
                    next,
                    PlaybackState::Playing | PlaybackState::Buffering
                ));
            }
            self.state = next;
            self.push_event(SessionEvent::StateChanged {
                generation: self.generation,
                from: prev,
                to: next,
            });
        }
    }

    pub(crate) fn cancel_in_flight(&mut self) {
        if let Some(req) = self.in_flight.take() {
            self.push_event(SessionEvent::CommandFinished {
                request_id: req.request_id,
                kind: req.kind,
                outcome: CommandOutcome::Cancelled,
            });
        }
    }

    pub(crate) fn snapshot(&mut self) -> SessionSnapshot {
        let collection_error = self.collect_output().err();
        SessionSnapshot {
            session_id: self.session_id,
            state: self.state,
            generation: self.generation,
            source_id: self.source_id,
            summary: self.summary.clone(),
            selected_track: self.selected_track,
            format: self.format,
            segment: self.segment,
            volume: self.volume,
            output_mode: if self.transport.is_some() {
                OutputMode::HeadlessCallback
            } else {
                OutputMode::HeadlessNullSink
            },
            audible_output: false,
            clock: self.clock.as_ref().map(FakeClock::snapshot),
            queued_frames: self.queued_frames,
            queued_bytes: self.queued_bytes,
            peak_queued_frames: self.peak_queued_frames,
            peak_queued_bytes: self.peak_queued_bytes,
            discarded_prefix_frames: self.discarded_prefix_frames,
            discarded_stale_blocks: self.discarded_stale_blocks,
            rejected_stale_reports: self.rejected_stale_reports,
            coalesced_progress_events: self.events.coalesced_progress_count(),
            worker_alive: self.worker_alive,
            sink_connected: self.output_connected(),
            last_error: collection_error.or_else(|| self.last_error.clone()),
        }
    }
}

pub(crate) struct SharedSession {
    pub(crate) active_generation: AtomicU64,
    pub(crate) inner: Mutex<SessionInner>,
    pub(crate) condvar: Condvar,
}

impl SharedSession {
    pub(crate) fn is_current(&self, generation: Generation) -> bool {
        self.active_generation.load(Ordering::Acquire) == generation.get()
    }
}

pub(crate) struct WorkerHandle {
    thread: Option<JoinHandle<()>>,
}

impl WorkerHandle {
    pub(crate) fn empty() -> Self {
        Self { thread: None }
    }

    pub(crate) fn spawn(shared: Arc<SharedSession>) -> Self {
        {
            let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.stopping = false;
            inner.worker_alive = true;
        }
        let handle = thread::Builder::new()
            .name("mediafacet-decode-worker".to_owned())
            .spawn(move || worker_loop(shared))
            .expect("spawn mediafacet decode worker thread");
        Self {
            thread: Some(handle),
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        self.thread.is_some()
    }

    pub(crate) fn join(&mut self) -> Result<(), EngineError> {
        if let Some(handle) = self.thread.take() {
            handle.join().map_err(|_| EngineError::WorkerPanicked)?;
        }
        Ok(())
    }
}

// The PCM lives in the worker's single scratch buffer until all slices
// have been published. The consumer never owns a second, partially read block.
struct StashedBlock {
    generation: Generation,
    start_frame: i64,
    sample_rate: u32,
    channels: u8,
    frame_offset: usize,
    total_frames: usize,
}

impl StashedBlock {
    fn remaining_frames(&self) -> usize {
        self.total_frames - self.frame_offset
    }

    fn commit(&mut self, inner: &mut SessionInner, samples: &[f32]) -> Result<(), EngineError> {
        let ch = usize::from(self.channels);
        let take = self
            .remaining_frames()
            .min(inner.free_pcm_frames())
            .min(inner.limits.decode.max_frames_per_block);
        let end = self.frame_offset + take;
        let slice = &samples[self.frame_offset * ch..end * ch];
        let first = self
            .start_frame
            .checked_add(self.frame_offset as i64)
            .ok_or(EngineError::Overflow)?;
        if let Some(writer) = &mut inner.transport {
            let clock = inner.clock.as_mut().expect("active playback clock");
            let snap = clock.snapshot();
            if first
                != snap
                    .queued
                    .to_frames(self.sample_rate, Rounding::Ceil)?
                    .get()
            {
                return Err(EngineError::Decode(
                    mediafacet_decode::DecodeError::CorruptTimestamp,
                ));
            }
            let timestamp = |offset: usize| {
                let frame = self
                    .start_frame
                    .checked_add(offset as i64)
                    .ok_or(EngineError::Overflow)?;
                Ok::<_, EngineError>(FrameCount::new(frame)?.at_rate(self.sample_rate)?)
            };
            clock.report(snap.key, Progress::Decoded(timestamp(self.total_frames)?))?;
            clock.report(snap.key, Progress::Queued(timestamp(end)?))?;
            let pushed = writer.push(self.generation, slice)?;
            debug_assert_eq!(pushed, take);
            let stats = writer.stats();
            inner.peak_queued_frames = stats.peak_queued_frames;
            inner.peak_queued_bytes = stats.peak_queued_frames * ch * size_of::<f32>();
            inner.collect_output()?;
            if inner.state == PlaybackState::Buffering {
                inner.transition_to(PlaybackState::Playing);
            }
        } else {
            commit_queued_block(
                inner,
                QueuedBlock {
                    generation: self.generation,
                    start_frame: first,
                    sample_rate: self.sample_rate,
                    channels: self.channels,
                    samples: slice.to_vec(),
                    frame_offset: 0,
                    total_frames: take,
                },
            )?;
        }
        self.frame_offset = end;
        Ok(())
    }
}

fn open_input(input: MediaInput, options: OpenOptions) -> Result<BoundedDecoder, EngineError> {
    match input {
        MediaInput::Path(path) => {
            let file = File::open(&path).map_err(|err| EngineError::Io(err.kind()))?;
            Ok(BoundedDecoder::open(file, options)?)
        }
        MediaInput::Bytes(bytes) => Ok(BoundedDecoder::open(Cursor::new(bytes), options)?),
        MediaInput::Reader(reader) => Ok(BoundedDecoder::open(BoxedMediaReader(reader), options)?),
    }
}

fn track_duration_frames(track: &TrackDescriptor, sample_rate: u32) -> Option<i64> {
    track
        .track
        .duration
        .and_then(|dur| dur.to_frames(sample_rate, Rounding::Floor).ok())
        .map(mediafacet_core::time::FrameCount::get)
}

fn min_opt(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

fn commit_queued_block(inner: &mut SessionInner, block: QueuedBlock) -> Result<(), EngineError> {
    let frames = block.remaining_frames();
    let bytes = block.remaining_bytes();
    let end_frame = block
        .start_frame
        .checked_add(i64::try_from(frames).map_err(|_| EngineError::Overflow)?)
        .ok_or(EngineError::Overflow)?;
    let end_time = FrameCount::new(end_frame)?.at_rate(block.sample_rate)?;

    if let Some(clock) = inner.clock.as_mut() {
        let key = clock.snapshot().key;
        clock.report(key, Progress::Decoded(end_time))?;
        clock.report(key, Progress::Queued(end_time))?;
    }

    inner.pcm_queue.push_back(block);
    inner.queued_frames += frames;
    inner.queued_bytes += bytes;
    inner.peak_queued_frames = inner.peak_queued_frames.max(inner.queued_frames);
    inner.peak_queued_bytes = inner.peak_queued_bytes.max(inner.queued_bytes);

    if inner.state == PlaybackState::Buffering {
        inner.transition_to(PlaybackState::Playing);
    }
    Ok(())
}

fn worker_loop(shared: Arc<SharedSession>) {
    let mut decoder: Option<BoundedDecoder> = None;
    let mut active_job_gen: Option<Generation> = None;
    let mut effective_start_frame: i64 = 0;
    let mut effective_end_frame: Option<i64> = None;
    let mut prefix_trim_active = false;
    let mut eof_reached = false;
    let mut stashed: Option<StashedBlock> = None;
    let geometry = shared
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .transport
        .as_ref()
        .map(|producer| producer.geometry());
    let mut samples = match geometry {
        Some(g) => vec![0.0; g.scratch * usize::from(g.format.channels)],
        None => Vec::new(),
    };

    loop {
        let next_action = {
            let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if inner.stopping {
                    drop(decoder);
                    inner.worker_alive = false;
                    shared.condvar.notify_all();
                    return;
                }

                if let Some(job) = inner.pending_job.take() {
                    stashed = None;
                    break WorkerAction::Job(job);
                }

                // Drop any stashed block belonging to a superseded generation.
                if let Some(block) = &stashed
                    && block.generation != inner.generation
                {
                    stashed = None;
                    inner.discarded_stale_blocks = inner.discarded_stale_blocks.saturating_add(1);
                }

                let is_active_play = matches!(
                    inner.state,
                    PlaybackState::Buffering | PlaybackState::Playing
                );
                let matches_gen = active_job_gen == Some(inner.generation);

                // Commit any stashed block slices while playback is active and queue has room.
                if is_active_play && matches_gen && inner.free_pcm_frames() > 0 {
                    if let Some(stash) = stashed.as_mut() {
                        if let Err(err) = stash.commit(&mut inner, &samples) {
                            inner.last_error = Some(err.clone());
                            if let Some(clock) = inner.clock.as_mut() {
                                clock.set_state(ClockState::Paused);
                            }
                            inner.transition_to(PlaybackState::Failed);
                            let generation = inner.generation;
                            inner.push_event(SessionEvent::Error {
                                generation,
                                error: err,
                            });
                        } else if stash.remaining_frames() == 0 {
                            stashed = None;
                            if eof_reached {
                                inner.mark_eof();
                            }
                        }
                        shared.condvar.notify_all();
                        continue;
                    }

                    if stashed.is_none() && decoder.is_some() && !inner.decoder_eof {
                        if eof_reached {
                            inner.mark_eof();
                            shared.condvar.notify_all();
                            continue;
                        }
                        break WorkerAction::Decode(inner.generation);
                    }
                }

                inner = shared
                    .condvar
                    .wait(inner)
                    .unwrap_or_else(|e| e.into_inner());
            }
        };

        match next_action {
            WorkerAction::Job(WorkerJob::Open {
                generation,
                request_id,
                input,
                options,
            }) => {
                if !shared.is_current(generation) {
                    continue;
                }
                decoder = None;
                active_job_gen = None;
                eof_reached = false;
                prefix_trim_active = false;
                effective_start_frame = 0;
                effective_end_frame = None;

                let opened = open_input(input, options).and_then(|dec| {
                    if let Some(g) = geometry
                        && (dec.format().sample_rate != g.format.sample_rate
                            || dec.format().channels != g.format.channels)
                    {
                        return Err(EngineError::OutputFormatMismatch);
                    }
                    Ok(dec)
                });
                let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.stopping {
                    drop(opened);
                    inner.worker_alive = false;
                    shared.condvar.notify_all();
                    return;
                }
                if !shared.is_current(generation) || inner.generation != generation {
                    drop(opened);
                    inner.discarded_stale_blocks = inner.discarded_stale_blocks.saturating_add(1);
                    shared.condvar.notify_all();
                    continue;
                }

                let completed_req = inner
                    .in_flight
                    .take_if(|req| req.generation == generation && req.request_id == request_id);

                match opened {
                    Ok(dec) => {
                        let summary = dec.summary().clone();
                        let selected = *dec.selected_track();
                        let format = dec.format();
                        let anchor = FrameCount::new(0)
                            .and_then(|f| f.at_rate(format.sample_rate))
                            .expect("zero frame timestamp is valid");
                        let key = ClockKey {
                            track: selected.track,
                            generation,
                        };
                        let clock = FakeClock::new(key, anchor)
                            .expect("zero anchor is valid for opened track");

                        effective_start_frame = 0;
                        effective_end_frame = track_duration_frames(&selected, format.sample_rate);
                        prefix_trim_active = false;
                        eof_reached = false;
                        active_job_gen = Some(generation);
                        decoder = Some(dec);

                        inner.summary = Some(summary);
                        inner.selected_track = Some(selected);
                        inner.format = Some(format);
                        inner.segment = None;
                        inner.clock = Some(clock);
                        inner.clear_pcm_queue();
                        inner.last_error = None;
                        inner.transition_to(PlaybackState::Ready);
                        if let Some(req) = completed_req {
                            inner.push_event(SessionEvent::CommandFinished {
                                request_id: req.request_id,
                                kind: req.kind,
                                outcome: CommandOutcome::Completed,
                            });
                        }
                    }
                    Err(err) => {
                        inner.summary = None;
                        inner.selected_track = None;
                        inner.format = None;
                        inner.segment = None;
                        inner.clock = None;
                        inner.clear_pcm_queue();
                        inner.last_error = Some(err.clone());
                        inner.push_event(SessionEvent::Error {
                            generation,
                            error: err.clone(),
                        });
                        inner.transition_to(PlaybackState::Failed);
                        if let Some(req) = completed_req {
                            inner.push_event(SessionEvent::CommandFinished {
                                request_id: req.request_id,
                                kind: req.kind,
                                outcome: CommandOutcome::Failed(err),
                            });
                        }
                    }
                }
                shared.condvar.notify_all();
            }

            WorkerAction::Job(WorkerJob::Seek {
                generation,
                request_id,
                kind,
                target,
                segment_start_frame,
                segment_end_frame,
            }) => {
                if !shared.is_current(generation) {
                    continue;
                }
                let seek_res = match decoder.as_mut() {
                    Some(dec) => {
                        let sample_rate = dec.format().sample_rate;
                        let dur_frames = track_duration_frames(dec.selected_track(), sample_rate);
                        let target_frame_res = target
                            .to_frames(sample_rate, Rounding::Ceil)
                            .map(FrameCount::get)
                            .map_err(EngineError::from);
                        match target_frame_res {
                            Ok(target_frame) => {
                                let eff_start = target_frame.max(segment_start_frame.unwrap_or(0));
                                let eff_end = min_opt(segment_end_frame, dur_frames);
                                if eff_end.is_some_and(|end_f| eff_start >= end_f) {
                                    Ok((target_frame, dur_frames))
                                } else {
                                    (if geometry.is_some() {
                                        dec.seek_packet(target)
                                    } else {
                                        dec.seek(target)
                                    })
                                    .map(|_| (target_frame, dur_frames))
                                    .map_err(EngineError::from)
                                }
                            }
                            Err(err) => Err(err),
                        }
                    }
                    None => Err(EngineError::InvalidState {
                        state: PlaybackState::Idle,
                        operation: "seek",
                    }),
                };

                let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.stopping {
                    drop(decoder);
                    inner.worker_alive = false;
                    shared.condvar.notify_all();
                    return;
                }
                if !shared.is_current(generation) || inner.generation != generation {
                    inner.discarded_stale_blocks = inner.discarded_stale_blocks.saturating_add(1);
                    shared.condvar.notify_all();
                    continue;
                }

                let completed_req = inner
                    .in_flight
                    .take_if(|req| req.generation == generation && req.request_id == request_id);

                match seek_res {
                    Ok((target_frame, dur_frames)) => {
                        effective_start_frame = target_frame.max(segment_start_frame.unwrap_or(0));
                        effective_end_frame = min_opt(segment_end_frame, dur_frames);
                        prefix_trim_active = true;
                        eof_reached =
                            effective_end_frame.is_some_and(|end_f| effective_start_frame >= end_f);
                        active_job_gen = Some(generation);
                        inner.clear_pcm_queue();
                        inner.last_error = None;

                        if inner.resume_after_seek {
                            if let Some(clock) = inner.clock.as_mut() {
                                clock.set_state(ClockState::Running);
                            }
                            inner.transition_to(PlaybackState::Buffering);
                        } else {
                            if let Some(clock) = inner.clock.as_mut() {
                                clock.set_state(ClockState::Paused);
                            }
                            inner.transition_to(PlaybackState::Paused);
                        }

                        if let Some(req) = completed_req {
                            inner.push_event(SessionEvent::CommandFinished {
                                request_id: req.request_id,
                                kind,
                                outcome: CommandOutcome::Completed,
                            });
                        }
                    }
                    Err(err) => {
                        inner.last_error = Some(err.clone());
                        if let Some(clock) = inner.clock.as_mut() {
                            clock.set_state(ClockState::Paused);
                        }
                        inner.push_event(SessionEvent::Error {
                            generation,
                            error: err.clone(),
                        });
                        inner.transition_to(PlaybackState::Failed);
                        if let Some(req) = completed_req {
                            inner.push_event(SessionEvent::CommandFinished {
                                request_id: req.request_id,
                                kind,
                                outcome: CommandOutcome::Failed(err),
                            });
                        }
                    }
                }
                shared.condvar.notify_all();
            }

            WorkerAction::Decode(my_gen) => {
                if !shared.is_current(my_gen) {
                    continue;
                }
                let Some(dec) = decoder.as_mut() else {
                    continue;
                };
                let sample_rate = dec.format().sample_rate;
                let channels = dec.format().channels;

                // Pull blocks until we produce a non-empty post-prefix/in-segment block,
                // reach EOF, hit an error, or get cancelled by a newer generation.
                let mut discarded_prefix: u64 = 0;
                let outcome = loop {
                    if !shared.is_current(my_gen) {
                        break DecodeStep::Cancelled;
                    }
                    let decoded = if geometry.is_some() {
                        dec.decode_packet_into(&mut samples)
                    } else {
                        dec.decode_next().map(|block| {
                            block.map(|block| {
                                samples = block.samples;
                                (block.start, block.frames.get() as usize)
                            })
                        })
                    };
                    match decoded {
                        Ok(Some((start, frames))) => {
                            if !shared.is_current(my_gen) {
                                break DecodeStep::Cancelled;
                            }
                            let Ok(b_start_fc) = start.to_frames(sample_rate, Rounding::Floor)
                            else {
                                break DecodeStep::Failed(EngineError::Overflow);
                            };
                            let mut b_start = b_start_fc.get();
                            let b_frames = frames as i64;
                            let Some(b_end) = b_start.checked_add(b_frames) else {
                                break DecodeStep::Failed(EngineError::Overflow);
                            };
                            let mut trim_front: usize = 0;

                            // Independent B-class post-seek decoded-prefix discard
                            // (observable behavior of TTPlayer PreciseSeekSource).
                            if prefix_trim_active {
                                if b_end <= effective_start_frame {
                                    discarded_prefix =
                                        discarded_prefix.saturating_add(b_frames as u64);
                                    continue;
                                }
                                if b_start < effective_start_frame {
                                    let cut = (effective_start_frame - b_start) as usize;
                                    trim_front = cut;
                                    discarded_prefix = discarded_prefix.saturating_add(cut as u64);
                                    b_start = effective_start_frame;
                                }
                                prefix_trim_active = false;
                            }

                            let mut keep_frames = (b_frames as usize).saturating_sub(trim_front);

                            // Half-open [start, end) clamping: never emit any frame >= end.
                            if let Some(end_f) = effective_end_frame {
                                if b_start >= end_f {
                                    eof_reached = true;
                                    break DecodeStep::Eof;
                                }
                                let max_in_segment = (end_f - b_start) as usize;
                                if keep_frames >= max_in_segment {
                                    keep_frames = max_in_segment;
                                    eof_reached = true;
                                }
                            }

                            if keep_frames == 0 {
                                if eof_reached {
                                    break DecodeStep::Eof;
                                }
                                continue;
                            }

                            break DecodeStep::Block(StashedBlock {
                                generation: my_gen,
                                start_frame: b_start_fc.get(),
                                sample_rate,
                                channels,
                                frame_offset: trim_front,
                                total_frames: trim_front + keep_frames,
                            });
                        }
                        Ok(None) => {
                            // Natural EOF clears prefix discard without fabricating PCM.
                            prefix_trim_active = false;
                            eof_reached = true;
                            break DecodeStep::Eof;
                        }
                        Err(err) => {
                            break DecodeStep::Failed(EngineError::Decode(err));
                        }
                    }
                };

                let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.stopping {
                    drop(decoder);
                    inner.worker_alive = false;
                    shared.condvar.notify_all();
                    return;
                }
                if !shared.is_current(my_gen) || inner.generation != my_gen {
                    inner.discarded_stale_blocks = inner.discarded_stale_blocks.saturating_add(1);
                    shared.condvar.notify_all();
                    continue;
                }

                inner.discarded_prefix_frames = inner
                    .discarded_prefix_frames
                    .saturating_add(discarded_prefix);

                match outcome {
                    DecodeStep::Cancelled => {
                        inner.discarded_stale_blocks =
                            inner.discarded_stale_blocks.saturating_add(1);
                    }
                    DecodeStep::Block(stash) => {
                        if let Some(writer) = &mut inner.transport {
                            writer.staging(stash.remaining_frames());
                        }
                        stashed = Some(stash);
                    }
                    DecodeStep::Eof => inner.mark_eof(),
                    DecodeStep::Failed(err) => {
                        inner.last_error = Some(err.clone());
                        if let Some(clock) = inner.clock.as_mut() {
                            clock.set_state(ClockState::Paused);
                        }
                        inner.push_event(SessionEvent::Error {
                            generation: my_gen,
                            error: err.clone(),
                        });
                        inner.transition_to(PlaybackState::Failed);
                    }
                }
                shared.condvar.notify_all();
            }
        }
    }
}

enum WorkerAction {
    Job(WorkerJob),
    Decode(Generation),
}

enum DecodeStep {
    Cancelled,
    Block(StashedBlock),
    Eof,
    Failed(EngineError),
}
