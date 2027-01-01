//! Headless playback session, accurate seek, segment boundaries and deterministic `NullSink`.
//!
//! This crate intentionally operates without audio devices or window systems. Every output
//! path, including the simulated [`transport::Renderer`], reports `audible_output = false`.

pub mod null_sink;
pub mod session;
pub mod transport;
pub mod worker;

pub use null_sink::{NullSink, NullSinkStats, RenderedBlock};
pub use session::Session;
pub use worker::{MediaInput, SeekableMedia};

use mediafacet_core::TimelineError;
use mediafacet_core::clock::ClockSnapshot;
use mediafacet_core::segment::{Generation, Segment, SourceId, TrackId};
use mediafacet_core::time::MediaTime;
use mediafacet_decode::{
    AudioFormat, DecodeError, DecodeLimits, ProbeSummary, TrackDescriptor, UnavailableReason,
};
use std::collections::VecDeque;
use std::fmt;
use std::num::NonZeroU64;

/// Default target decoded PCM buffer depth in milliseconds.
pub const DEFAULT_TARGET_BUFFER_MS: u32 = 200;
/// Default maximum decoded PCM buffer depth in milliseconds.
pub const DEFAULT_MAX_BUFFER_MS: u32 = 500;
/// Hard ceiling on decoded PCM buffer depth in milliseconds.
pub const HARD_MAX_BUFFER_MS: u32 = 500;
/// Default maximum decoded PCM buffer size in bytes (4 MiB).
pub const DEFAULT_MAX_BUFFER_BYTES: usize = 4 * 1024 * 1024;
/// Hard ceiling on decoded PCM buffer size in bytes (4 MiB).
pub const HARD_MAX_BUFFER_BYTES: usize = 4 * 1024 * 1024;
/// Default bounded event queue capacity.
pub const DEFAULT_MAX_EVENT_QUEUE: usize = 256;
/// Hard ceiling on bounded event queue capacity.
pub const HARD_MAX_EVENT_QUEUE: usize = 256;

macro_rules! engine_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        pub struct $name(NonZeroU64);

        impl $name {
            /// Construct an identifier from a non-zero integer.
            pub fn new(value: u64) -> Result<Self, EngineError> {
                NonZeroU64::new(value).map(Self).ok_or(EngineError::ZeroId)
            }

            /// Return the underlying non-zero integer value.
            pub fn get(self) -> u64 {
                self.0.get()
            }

            /// Return the next strictly greater identifier without wrapping.
            pub fn next(self) -> Result<Self, EngineError> {
                Self::new(self.get().checked_add(1).ok_or(EngineError::Overflow)?)
            }
        }
    };
}

engine_id!(
    SessionId,
    "Unique non-zero identifier for a playback session."
);
engine_id!(
    RequestId,
    "Monotonic non-zero identifier returned for every accepted session command."
);

/// Playback session lifecycle state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaybackState {
    Idle,
    Opening,
    Ready,
    Buffering,
    Playing,
    Paused,
    Seeking,
    Ended,
    Interrupted,
    Failed,
    Closed,
}

/// Active output mode of a session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputMode {
    /// Deterministic headless sink with no audio hardware (`audible_output == false`).
    HeadlessNullSink,
    /// Simulated pulls into caller-owned buffers. No device attached.
    HeadlessCallback,
}

/// High-level engine capabilities audited for baseline availability and degradation.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EngineCapability {
    HeadlessAudioSession,
    AccurateSeekAndSegments,
    ApplicationVolumeGain,
    AudibleAudioOutput,
    HardwareVideoDecode,
    SystemAudioCapture,
    HdrVideoOutput,
}

/// Structured reason explaining why a capability is degraded or unavailable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CapabilityReason {
    HeadlessNullSinkOnly,
    NotImplementedInMilestone,
    FeatureDisabled,
}

/// Availability and degradation contract for an [`EngineCapability`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CapabilityState {
    Available,
    Degraded {
        reason: CapabilityReason,
        fallback: &'static str,
    },
    Unavailable {
        reason: CapabilityReason,
    },
}

/// Declarative status entry for an engine capability.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EngineCapabilityStatus {
    pub capability: EngineCapability,
    pub state: CapabilityState,
    pub notes: &'static str,
}

/// Explicit capability matrix for `mediafacet-engine` in M05 headless mode.
pub const ENGINE_CAPABILITIES: &[EngineCapabilityStatus] = &[
    EngineCapabilityStatus {
        capability: EngineCapability::HeadlessAudioSession,
        state: CapabilityState::Available,
        notes: "Async command/event session state machine with monotonic generations and bounded queues",
    },
    EngineCapabilityStatus {
        capability: EngineCapability::AccurateSeekAndSegments,
        state: CapabilityState::Available,
        notes: "Decoded-prefix trimming after landed seek and exact half-open [start, end) segment clamping",
    },
    EngineCapabilityStatus {
        capability: EngineCapability::ApplicationVolumeGain,
        state: CapabilityState::Available,
        notes: "Linear application gain in [0.0, 1.0]; never mutates OS or hardware master volume",
    },
    EngineCapabilityStatus {
        capability: EngineCapability::AudibleAudioOutput,
        state: CapabilityState::Degraded {
            reason: CapabilityReason::HeadlessNullSinkOnly,
            fallback: "NullSink deterministic headless rendering (audible_output = false)",
        },
        notes: "Real audio hardware output is deferred to later platform milestones",
    },
    EngineCapabilityStatus {
        capability: EngineCapability::HardwareVideoDecode,
        state: CapabilityState::Unavailable {
            reason: CapabilityReason::NotImplementedInMilestone,
        },
        notes: "Video decoding is out of scope for the M05 audio session baseline",
    },
    EngineCapabilityStatus {
        capability: EngineCapability::SystemAudioCapture,
        state: CapabilityState::Unavailable {
            reason: CapabilityReason::NotImplementedInMilestone,
        },
        notes: "Capture backends are isolated from the baseline engine",
    },
    EngineCapabilityStatus {
        capability: EngineCapability::HdrVideoOutput,
        state: CapabilityState::Unavailable {
            reason: CapabilityReason::NotImplementedInMilestone,
        },
        notes: "HDR video output is unimplemented and never required by baseline builds",
    },
];

/// Query the availability or degradation status of an [`EngineCapability`].
pub fn query_engine_capability(capability: EngineCapability) -> CapabilityState {
    ENGINE_CAPABILITIES
        .iter()
        .find(|entry| entry.capability == capability)
        .map_or(
            CapabilityState::Unavailable {
                reason: CapabilityReason::NotImplementedInMilestone,
            },
            |entry| entry.state,
        )
}

/// Resource limits enforced on decoded PCM buffering, events and underlying decoding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionLimits {
    /// Target buffered PCM duration in milliseconds.
    pub target_buffer_ms: u32,
    /// Maximum buffered PCM duration in milliseconds (at most [`HARD_MAX_BUFFER_MS`]).
    pub max_buffer_ms: u32,
    /// Maximum buffered PCM size in bytes (at most [`HARD_MAX_BUFFER_BYTES`]).
    pub max_buffer_bytes: usize,
    /// Maximum queued session events (at most [`HARD_MAX_EVENT_QUEUE`]).
    pub max_event_queue: usize,
    /// Per-read and per-block budgets passed to `mediafacet-decode`.
    pub decode: DecodeLimits,
}

impl Default for SessionLimits {
    fn default() -> Self {
        Self {
            target_buffer_ms: DEFAULT_TARGET_BUFFER_MS,
            max_buffer_ms: DEFAULT_MAX_BUFFER_MS,
            max_buffer_bytes: DEFAULT_MAX_BUFFER_BYTES,
            max_event_queue: DEFAULT_MAX_EVENT_QUEUE,
            decode: DecodeLimits::default(),
        }
    }
}

impl SessionLimits {
    /// Validate that all configured limits are positive and within hard safety ceilings.
    pub fn validate(&self) -> Result<(), EngineError> {
        if self.max_buffer_ms == 0
            || self.max_buffer_ms > HARD_MAX_BUFFER_MS
            || self.target_buffer_ms == 0
            || self.target_buffer_ms > self.max_buffer_ms
            || self.max_buffer_bytes < 1024
            || self.max_buffer_bytes > HARD_MAX_BUFFER_BYTES
            || self.max_event_queue == 0
            || self.max_event_queue > HARD_MAX_EVENT_QUEUE
        {
            return Err(EngineError::InvalidLimits);
        }
        self.decode
            .validate()
            .map_err(|_| EngineError::InvalidLimits)?;
        Ok(())
    }

    /// Compute the strict maximum buffered PCM frame count for an audio stream format.
    pub fn max_buffer_frames(&self, sample_rate: u32, channels: u8) -> usize {
        let bytes_per_frame = usize::from(channels.max(1)) * std::mem::size_of::<f32>();
        let by_time = ((u64::from(sample_rate) * u64::from(self.max_buffer_ms)) / 1000).max(1);
        let by_bytes = (self.max_buffer_bytes / bytes_per_frame).max(1);
        usize::try_from(by_time).unwrap_or(usize::MAX).min(by_bytes)
    }

    /// Compute the target buffered PCM frame count, bounded by [`Self::max_buffer_frames`].
    pub fn target_buffer_frames(&self, sample_rate: u32, channels: u8) -> usize {
        let max_frames = self.max_buffer_frames(sample_rate, channels);
        let by_time = ((u64::from(sample_rate) * u64::from(self.target_buffer_ms)) / 1000).max(1);
        usize::try_from(by_time)
            .unwrap_or(max_frames)
            .min(max_frames)
    }
}

/// Asynchronous or synchronous command category tracked by [`RequestId`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandKind {
    Open,
    SelectTrack,
    Play,
    Pause,
    Seek,
    SetSegment,
    SetVolume,
    Stop,
    Close,
    RecoverSink,
}

/// Terminal resolution of a command identified by [`RequestId`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommandOutcome {
    Completed,
    Cancelled,
    Failed(EngineError),
}

/// Event delivered through [`Session::poll_events`](crate::Session::poll_events).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionEvent {
    /// Terminal completion, cancellation, or failure of a command.
    CommandFinished {
        request_id: RequestId,
        kind: CommandKind,
        outcome: CommandOutcome,
    },
    /// Legal state machine transition.
    StateChanged {
        generation: Generation,
        from: PlaybackState,
        to: PlaybackState,
    },
    /// Coalesceable playback progress update.
    Progress {
        generation: Generation,
        position: MediaTime,
        buffered_frames: usize,
    },
    /// Natural end-of-stream or segment right-endpoint completion after PCM drain.
    EndOfStream {
        generation: Generation,
        position: MediaTime,
    },
    /// Error emitted during opening, decoding, seeking, or sink submission.
    Error {
        generation: Generation,
        error: EngineError,
    },
}

impl SessionEvent {
    /// Returns `true` when newer updates may coalesce this event without loss of terminal state.
    pub const fn is_coalesceable(&self) -> bool {
        matches!(self, Self::Progress { .. })
    }
}

/// Immutable point-in-time snapshot of a playback session.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionSnapshot {
    pub session_id: SessionId,
    pub state: PlaybackState,
    pub generation: Generation,
    pub source_id: Option<SourceId>,
    pub summary: Option<ProbeSummary>,
    pub selected_track: Option<TrackDescriptor>,
    pub format: Option<AudioFormat>,
    pub segment: Option<Segment>,
    pub volume: f32,
    pub output_mode: OutputMode,
    /// Always `false` in M05 headless `NullSink` mode.
    pub audible_output: bool,
    pub clock: Option<ClockSnapshot>,
    pub queued_frames: usize,
    pub queued_bytes: usize,
    pub peak_queued_frames: usize,
    pub peak_queued_bytes: usize,
    pub discarded_prefix_frames: u64,
    pub discarded_stale_blocks: u64,
    pub rejected_stale_reports: u64,
    pub coalesced_progress_events: u64,
    pub worker_alive: bool,
    pub sink_connected: bool,
    pub last_error: Option<EngineError>,
}

impl SessionSnapshot {
    /// Current presentation or pending-seek anchor position when a source clock is active.
    pub fn position(&self) -> Option<MediaTime> {
        self.clock.map(|c| c.position())
    }
}

/// Typed errors returned by `mediafacet-engine`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EngineError {
    InvalidLimits,
    ZeroId,
    Overflow,
    Closed,
    InvalidState {
        state: PlaybackState,
        operation: &'static str,
    },
    InvalidVolume,
    OutputFormatMismatch,
    InputEnded,
    OutOfBounds,
    WrongTrack,
    TrackNotFound(TrackId),
    TrackUnavailable {
        track_id: TrackId,
        reason: UnavailableReason,
    },
    EventQueueFull {
        capacity: usize,
    },
    SinkDisconnected,
    Io(std::io::ErrorKind),
    Decode(DecodeError),
    Timeline(TimelineError),
    WorkerPanicked,
}

impl From<TimelineError> for EngineError {
    fn from(value: TimelineError) -> Self {
        Self::Timeline(value)
    }
}

impl From<DecodeError> for EngineError {
    fn from(value: DecodeError) -> Self {
        Self::Decode(value)
    }
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLimits => f.write_str("invalid session resource limits"),
            Self::ZeroId => f.write_str("identifier must be non-zero"),
            Self::Overflow => f.write_str("monotonic counter overflow"),
            Self::Closed => f.write_str("playback session is closed"),
            Self::InvalidState { state, operation } => {
                write!(f, "operation '{operation}' is invalid in state {state:?}")
            }
            Self::OutputFormatMismatch => f.write_str("callback PCM format mismatch"),
            Self::InputEnded => f.write_str("input ended for this generation"),
            Self::InvalidVolume => f.write_str("volume must be a finite float within 0.0..=1.0"),
            Self::OutOfBounds => f.write_str("position is outside track or active segment bounds"),
            Self::WrongTrack => f.write_str("segment or report does not match the active track"),
            Self::TrackNotFound(id) => write!(f, "track {} not found in open source", id.get()),
            Self::TrackUnavailable { track_id, reason } => {
                write!(f, "track {} is unavailable: {reason:?}", track_id.get())
            }
            Self::EventQueueFull { capacity } => write!(
                f,
                "bounded event queue is full ({capacity} unpolled terminal/state events)"
            ),
            Self::SinkDisconnected => f.write_str("output sink is disconnected"),
            Self::Io(kind) => write!(f, "I/O error while accessing media source: {kind:?}"),
            Self::Decode(err) => write!(f, "decode error: {err}"),
            Self::Timeline(err) => write!(f, "timeline error: {err}"),
            Self::WorkerPanicked => f.write_str("background decode worker terminated unexpectedly"),
        }
    }
}

impl std::error::Error for EngineError {}

/// Bounded FIFO event queue that coalesces [`SessionEvent::Progress`] updates and never
/// silently drops terminal or state-transition events.
#[derive(Clone, Debug)]
pub struct BoundedEventQueue {
    capacity: usize,
    events: VecDeque<SessionEvent>,
    coalesced_progress: u64,
}

impl BoundedEventQueue {
    /// Create a bounded event queue with capacity in `1..=HARD_MAX_EVENT_QUEUE`.
    pub fn new(capacity: usize) -> Result<Self, EngineError> {
        if capacity == 0 || capacity > HARD_MAX_EVENT_QUEUE {
            return Err(EngineError::InvalidLimits);
        }
        Ok(Self {
            capacity,
            events: VecDeque::with_capacity(capacity.min(64)),
            coalesced_progress: 0,
        })
    }

    /// Configured maximum number of buffered events.
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Number of currently queued events.
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// Returns `true` when no events are queued.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Total number of `Progress` events coalesced or evicted to protect terminal events.
    pub const fn coalesced_progress_count(&self) -> u64 {
        self.coalesced_progress
    }

    /// Number of non-coalesceable (terminal/state/error) events currently queued.
    pub fn terminal_count(&self) -> usize {
        self.events
            .iter()
            .filter(|ev| !ev.is_coalesceable())
            .count()
    }

    /// Returns `true` when at least `needed` non-coalesceable events can be pushed without
    /// dropping any existing non-coalesceable events.
    pub fn can_accept_terminal(&self, needed: usize) -> bool {
        self.terminal_count().saturating_add(needed) <= self.capacity
    }

    /// Enqueue an event.
    ///
    /// - `Progress` events replace an existing queued `Progress` event (or are coalesced if
    ///   the queue is full of non-coalesceable events).
    /// - Non-coalesceable events evict at most one queued `Progress` event when full; if the
    ///   queue is saturated with non-coalesceable events, returns [`EngineError::EventQueueFull`]
    ///   without dropping any queued event.
    pub fn push(&mut self, event: SessionEvent) -> Result<(), EngineError> {
        if event.is_coalesceable() {
            if let Some(pos) = self.events.iter().position(SessionEvent::is_coalesceable) {
                self.events.remove(pos);
                self.coalesced_progress = self.coalesced_progress.saturating_add(1);
                self.events.push_back(event);
                return Ok(());
            }
            if self.events.len() >= self.capacity {
                self.coalesced_progress = self.coalesced_progress.saturating_add(1);
                return Ok(());
            }
            self.events.push_back(event);
            return Ok(());
        }

        if self.events.len() >= self.capacity {
            if let Some(pos) = self.events.iter().position(SessionEvent::is_coalesceable) {
                self.events.remove(pos);
                self.coalesced_progress = self.coalesced_progress.saturating_add(1);
            } else {
                return Err(EngineError::EventQueueFull {
                    capacity: self.capacity,
                });
            }
        }
        self.events.push_back(event);
        Ok(())
    }

    /// Drain all queued events in FIFO order.
    pub fn drain_all(&mut self) -> Vec<SessionEvent> {
        self.events.drain(..).collect()
    }

    /// Drain up to `max_events` queued events in FIFO order.
    pub fn drain_up_to(&mut self, max_events: usize) -> Vec<SessionEvent> {
        let count = max_events.min(self.events.len());
        self.events.drain(..count).collect()
    }
}
