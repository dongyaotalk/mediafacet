//! Wire values only. No borrowed data or engine-specific layouts.
#![forbid(unsafe_code)]
use mediafacet_core::{TimelineError, time::MediaTime};
use mediafacet_decode::{CodecKind, ContainerFormat, DecodeError};
use mediafacet_engine::{
    CommandKind, CommandOutcome, EngineError, PlaybackState, SessionEvent, SessionSnapshot,
    transport::TransportStats,
};

pub const ABI_VERSION: u32 = 1;
pub const CAP_HEADLESS: u64 = 1;
pub const CAP_RENDER: u64 = 2;
pub const CAP_SEGMENTS: u64 = 4;
pub const CAP_VOLUME: u64 = 8;
pub const CAP_WAV: u64 = 16;
pub const CAP_FLAC: u64 = 32;
pub const CAP_MP3: u64 = 64;
pub const CAP_AAC: u64 = 128;

pub const OK: i32 = 0;
pub const ERR_INVALID: i32 = -1;
pub const ERR_NULL: i32 = -2;
pub const ERR_UTF8: i32 = -3;
pub const ERR_OVERFLOW: i32 = -4;
pub const ERR_BUFFER: i32 = -5;
pub const ERR_VERSION: i32 = -6;
pub const ERR_FORMAT: i32 = -7;
pub const ERR_STATE: i32 = -8;
pub const ERR_IO: i32 = -9;
pub const ERR_DECODE: i32 = -10;
pub const ERR_CANCELLED: i32 = -11;
pub const ERR_STALE: i32 = -12;
pub const ERR_SESSION: i32 = -13;
pub const ERR_QUEUE: i32 = -14;
pub const ERR_TOKEN: i32 = -15;
pub const ERR_DISCONNECTED: i32 = -16;
pub const ERR_BUSY: i32 = -17;
pub const ERR_CLOSED: i32 = -18;
pub const ERR_INTERNAL: i32 = -19;
pub const ERR_EMPTY: i32 = -20;
pub const ERR_ORDER: i32 = -21;
pub const ERR_STOPPING: i32 = -22;
pub const STATE_IDLE: u32 = 1;
pub const STATE_OPENING: u32 = 2;
pub const STATE_READY: u32 = 3;
pub const STATE_BUFFERING: u32 = 4;
pub const STATE_PLAYING: u32 = 5;
pub const STATE_PAUSED: u32 = 6;
pub const STATE_SEEKING: u32 = 7;
pub const STATE_ENDED: u32 = 8;
pub const STATE_INTERRUPTED: u32 = 9;
pub const STATE_FAILED: u32 = 10;
pub const STATE_CLOSED: u32 = 11;
pub const EVENT_COMMAND: u32 = 1;
pub const EVENT_STATE: u32 = 2;
pub const EVENT_PROGRESS: u32 = 3;
pub const EVENT_EOF: u32 = 4;
pub const EVENT_ERROR: u32 = 5;
pub const COMMAND_OPEN: u32 = 1;
pub const COMMAND_SELECT_TRACK: u32 = 2;
pub const COMMAND_PLAY: u32 = 3;
pub const COMMAND_PAUSE: u32 = 4;
pub const COMMAND_SEEK: u32 = 5;
pub const COMMAND_SET_SEGMENT: u32 = 6;
pub const COMMAND_SET_VOLUME: u32 = 7;
pub const COMMAND_STOP: u32 = 8;
pub const COMMAND_CLOSE: u32 = 9;
pub const COMMAND_RECOVER: u32 = 10;
pub const OUTCOME_COMPLETED: u32 = 1;
pub const OUTCOME_CANCELLED: u32 = 2;
pub const OUTCOME_FAILED: u32 = 3;
pub const RENDER_INACTIVE: u32 = 1;
pub const RENDER_INVALID: u32 = 2;
pub const RENDER_PRIMING: u32 = 3;
pub const RENDER_MEDIA: u32 = 4;
pub const RENDER_UNDERRUN: u32 = 5;
pub const RENDER_DRAINED: u32 = 6;
pub const CONFIDENCE_EXACT: u32 = 1;
pub const CONFIDENCE_ESTIMATED: u32 = 2;
pub const CONTAINER_WAV: u32 = 1;
pub const CONTAINER_FLAC: u32 = 2;
pub const CONTAINER_MP3: u32 = 3;
pub const CONTAINER_ISOMP4: u32 = 4;
pub const CODEC_PCM_S16LE: u32 = 1;
pub const CODEC_FLAC: u32 = 2;
pub const CODEC_MP3: u32 = 3;
pub const CODEC_AAC_LC: u32 = 4;

pub(crate) fn message(status: i32) -> &'static str {
    match status {
        OK => "Success",
        ERR_INVALID => "Invalid argument",
        ERR_NULL => "Null pointer",
        ERR_UTF8 => "Invalid UTF-8",
        ERR_OVERFLOW => "Numeric overflow",
        ERR_BUFFER => "Buffer too small",
        ERR_VERSION => "Incompatible ABI version",
        ERR_FORMAT => "Unsupported or mismatched format",
        ERR_STATE => "Invalid playback state",
        ERR_IO => "File access failed",
        ERR_DECODE => "Decode failed",
        ERR_CANCELLED => "Request cancelled",
        ERR_STALE => "Stale generation",
        ERR_SESSION => "Wrong session",
        ERR_QUEUE => "Event queue full",
        ERR_TOKEN => "Render token already leased",
        ERR_DISCONNECTED => "Output disconnected",
        ERR_BUSY => "Resource busy",
        ERR_CLOSED => "Session closed",
        ERR_INTERNAL => "Internal failure",
        ERR_EMPTY => "No pending event",
        ERR_ORDER => "Invalid presentation cursor",
        ERR_STOPPING => "Output stopping",
        _ => "Unknown MediaFacet status",
    }
}

pub(crate) fn timeline(error: TimelineError) -> i32 {
    match error {
        TimelineError::Overflow => ERR_OVERFLOW,
        TimelineError::StaleGeneration => ERR_STALE,
        TimelineError::OutOfOrder | TimelineError::NotSubmitted => ERR_ORDER,
        TimelineError::Frozen => ERR_STATE,
        _ => ERR_INVALID,
    }
}

pub(crate) fn code(error: EngineError) -> i32 {
    use EngineError::*;
    match error {
        InvalidLimits | ZeroId | InvalidVolume | OutOfBounds | WrongTrack | TrackNotFound(_) => {
            ERR_INVALID
        }
        Overflow => ERR_OVERFLOW,
        Closed => ERR_CLOSED,
        InvalidState { .. } | InputEnded => ERR_STATE,
        OutputFormatMismatch | TrackUnavailable { .. } => ERR_FORMAT,
        EventQueueFull { .. } => ERR_QUEUE,
        SinkDisconnected => ERR_DISCONNECTED,
        Io(_) | Decode(DecodeError::Io(_)) => ERR_IO,
        Decode(
            DecodeError::UnsupportedContainer
            | DecodeError::UnsupportedCodec
            | DecodeError::UnsupportedAudioSpec { .. }
            | DecodeError::NoSupportedTrack
            | DecodeError::ExtensionMismatch { .. },
        ) => ERR_FORMAT,
        Timeline(e) | Decode(DecodeError::Timeline(e)) => timeline(e),
        Decode(_) => ERR_DECODE,
        WorkerPanicked => ERR_INTERNAL,
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaFacetTime {
    pub size: u32,
    pub version: u32,
    pub ticks: i64,
    pub numerator: u32,
    pub denominator: u32,
}
impl Default for MediaFacetTime {
    fn default() -> Self {
        Self {
            size: size_of::<Self>() as u32,
            version: ABI_VERSION,
            ticks: Default::default(),
            numerator: Default::default(),
            denominator: Default::default(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaFacetConfig {
    pub size: u32,
    pub version: u32,
    pub sample_rate: u32,
    pub channels: u32,
    pub max_callback_frames: u32,
    pub target_buffer_ms: u32,
    pub max_buffer_ms: u32,
    pub max_buffer_bytes: u32,
    pub max_events: u32,
    pub reserved: u32,
}
impl Default for MediaFacetConfig {
    fn default() -> Self {
        Self {
            size: size_of::<Self>() as u32,
            version: ABI_VERSION,
            sample_rate: Default::default(),
            channels: Default::default(),
            max_callback_frames: Default::default(),
            target_buffer_ms: Default::default(),
            max_buffer_ms: Default::default(),
            max_buffer_bytes: Default::default(),
            max_events: Default::default(),
            reserved: Default::default(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaFacetSnapshot {
    pub size: u32,
    pub version: u32,
    pub session_id: u64,
    pub source_id: u64,
    pub track_id: u64,
    pub segment_id: u64,
    pub generation: u64,
    pub queued_frames: u64,
    pub rejected_stale_reports: u64,
    pub discarded_stale_blocks: u64,
    pub state: u32,
    pub sample_rate: u32,
    pub channels: u32,
    pub bits_per_sample: u32,
    pub container: u32,
    pub codec: u32,
    pub track_count: u32,
    pub connected: u32,
    pub worker_alive: u32,
    pub confidence: u32,
    pub volume: f32,
    pub last_error: i32,
    pub duration: MediaFacetTime,
    pub position: MediaFacetTime,
    pub anchor: MediaFacetTime,
    pub decoded: MediaFacetTime,
    pub queued: MediaFacetTime,
    pub submitted: MediaFacetTime,
    pub presented: MediaFacetTime,
    pub segment_start: MediaFacetTime,
    pub segment_end: MediaFacetTime,
}
impl Default for MediaFacetSnapshot {
    fn default() -> Self {
        Self {
            size: size_of::<Self>() as u32,
            version: ABI_VERSION,
            session_id: Default::default(),
            source_id: Default::default(),
            track_id: Default::default(),
            segment_id: Default::default(),
            generation: Default::default(),
            queued_frames: Default::default(),
            rejected_stale_reports: Default::default(),
            discarded_stale_blocks: Default::default(),
            state: Default::default(),
            sample_rate: Default::default(),
            channels: Default::default(),
            bits_per_sample: Default::default(),
            container: Default::default(),
            codec: Default::default(),
            track_count: Default::default(),
            connected: Default::default(),
            worker_alive: Default::default(),
            confidence: Default::default(),
            volume: Default::default(),
            last_error: Default::default(),
            duration: Default::default(),
            position: Default::default(),
            anchor: Default::default(),
            decoded: Default::default(),
            queued: Default::default(),
            submitted: Default::default(),
            presented: Default::default(),
            segment_start: Default::default(),
            segment_end: Default::default(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaFacetEvent {
    pub size: u32,
    pub version: u32,
    pub session_id: u64,
    pub request_id: u64,
    pub generation: u64,
    pub buffered_frames: u64,
    pub kind: u32,
    pub command: u32,
    pub outcome: u32,
    pub from_state: u32,
    pub state: u32,
    pub error: i32,
    pub position: MediaFacetTime,
}
impl Default for MediaFacetEvent {
    fn default() -> Self {
        Self {
            size: size_of::<Self>() as u32,
            version: ABI_VERSION,
            session_id: Default::default(),
            request_id: Default::default(),
            generation: Default::default(),
            buffered_frames: Default::default(),
            kind: Default::default(),
            command: Default::default(),
            outcome: Default::default(),
            from_state: Default::default(),
            state: Default::default(),
            error: Default::default(),
            position: Default::default(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaFacetStats {
    pub size: u32,
    pub version: u32,
    pub session_id: u64,
    pub generation: u64,
    pub submitted: u64,
    pub presented: u64,
    pub media_frames: u64,
    pub silence_frames: u64,
    pub underruns: u64,
    pub recoveries: u64,
    pub reconnections: u64,
    pub invalid_requests: u64,
    pub discarded_frames: u64,
    pub latency_ns: u64,
    pub capacity_frames: u32,
    pub scratch_frames: u32,
    pub prefill_frames: u32,
    pub low_water_frames: u32,
    pub pcm_bytes: u32,
    pub queued_frames: u32,
    pub peak_queued_frames: u32,
    pub staged_frames: u32,
    pub pending_frames: u32,
    pub peak_pending_frames: u32,
    pub priming: u32,
    pub eof: u32,
}
impl Default for MediaFacetStats {
    fn default() -> Self {
        Self {
            size: size_of::<Self>() as u32,
            version: ABI_VERSION,
            session_id: Default::default(),
            generation: Default::default(),
            submitted: Default::default(),
            presented: Default::default(),
            media_frames: Default::default(),
            silence_frames: Default::default(),
            underruns: Default::default(),
            recoveries: Default::default(),
            reconnections: Default::default(),
            invalid_requests: Default::default(),
            discarded_frames: Default::default(),
            latency_ns: Default::default(),
            capacity_frames: Default::default(),
            scratch_frames: Default::default(),
            prefill_frames: Default::default(),
            low_water_frames: Default::default(),
            pcm_bytes: Default::default(),
            queued_frames: Default::default(),
            peak_queued_frames: Default::default(),
            staged_frames: Default::default(),
            pending_frames: Default::default(),
            peak_pending_frames: Default::default(),
            priming: Default::default(),
            eof: Default::default(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaFacetReport {
    pub size: u32,
    pub version: u32,
    pub session_id: u64,
    pub generation: u64,
    pub submitted: u64,
    pub state: u32,
    pub media_frames: u32,
    pub silence_frames: u32,
    pub connected: u32,
}
impl Default for MediaFacetReport {
    fn default() -> Self {
        Self {
            size: size_of::<Self>() as u32,
            version: ABI_VERSION,
            session_id: Default::default(),
            generation: Default::default(),
            submitted: Default::default(),
            state: Default::default(),
            media_frames: Default::default(),
            silence_frames: Default::default(),
            connected: Default::default(),
        }
    }
}

impl From<MediaTime> for MediaFacetTime {
    fn from(t: MediaTime) -> Self {
        let (numerator, denominator) = t.base().ratio();
        Self {
            ticks: t.ticks(),
            numerator,
            denominator,
            ..Self::default()
        }
    }
}

fn state(value: PlaybackState) -> u32 {
    match value {
        PlaybackState::Idle => STATE_IDLE,
        PlaybackState::Opening => STATE_OPENING,
        PlaybackState::Ready => STATE_READY,
        PlaybackState::Buffering => STATE_BUFFERING,
        PlaybackState::Playing => STATE_PLAYING,
        PlaybackState::Paused => STATE_PAUSED,
        PlaybackState::Seeking => STATE_SEEKING,
        PlaybackState::Ended => STATE_ENDED,
        PlaybackState::Interrupted => STATE_INTERRUPTED,
        PlaybackState::Failed => STATE_FAILED,
        PlaybackState::Closed => STATE_CLOSED,
    }
}

impl From<SessionSnapshot> for MediaFacetSnapshot {
    fn from(s: SessionSnapshot) -> Self {
        let mut out = Self {
            session_id: s.session_id.get(),
            generation: s.generation.get(),
            state: state(s.state),
            source_id: s.source_id.map_or(0, |x| x.get()),
            track_count: s.summary.as_ref().map_or(0, |x| x.tracks.len() as u32),
            queued_frames: s.queued_frames as u64,
            rejected_stale_reports: s.rejected_stale_reports,
            discarded_stale_blocks: s.discarded_stale_blocks,
            volume: s.volume,
            worker_alive: s.worker_alive.into(),
            connected: s.sink_connected.into(),
            last_error: s.last_error.map_or(OK, code),
            ..Self::default()
        };
        if let Some(t) = s.selected_track {
            out.track_id = t.track.id.get();
            if let Some(duration) = t.track.duration {
                out.duration = duration.into();
            }
        }
        if let Some(f) = s.format {
            out.sample_rate = f.sample_rate;
            out.channels = f.channels.into();
            out.bits_per_sample = f.bits_per_sample.unwrap_or(0).into();
            out.container = match f.container {
                ContainerFormat::Wav => CONTAINER_WAV,
                ContainerFormat::Mp3 => CONTAINER_MP3,
                ContainerFormat::Flac => CONTAINER_FLAC,
                ContainerFormat::IsoMp4 => CONTAINER_ISOMP4,
            };
            out.codec = match f.codec {
                CodecKind::PcmS16Le => CODEC_PCM_S16LE,
                CodecKind::Mp3 => CODEC_MP3,
                CodecKind::Flac => CODEC_FLAC,
                CodecKind::AacLc => CODEC_AAC_LC,
            };
        }
        if let Some(seg) = s.segment {
            out.segment_id = seg.id.get();
            out.segment_start = seg.start().into();
            out.segment_end = seg.end().into();
        }
        if let Some(c) = s.clock {
            out.anchor = c.anchor.into();
            out.position = c.position().into();
            out.decoded = c.decoded.into();
            out.queued = c.queued.into();
            out.submitted = c.submitted.into();
            if let Some(p) = c.presented {
                out.presented = p.position.into();
                out.confidence = match p.confidence {
                    mediafacet_core::clock::Confidence::Exact => CONFIDENCE_EXACT,
                    mediafacet_core::clock::Confidence::Estimated => CONFIDENCE_ESTIMATED,
                };
            }
        }
        out
    }
}

impl MediaFacetEvent {
    pub(crate) fn convert(session_id: u64, event: SessionEvent) -> Self {
        let mut out = Self {
            session_id,
            ..Self::default()
        };
        match event {
            SessionEvent::CommandFinished {
                request_id,
                kind,
                outcome,
            } => {
                out.kind = EVENT_COMMAND;
                out.request_id = request_id.get();
                out.command = match kind {
                    CommandKind::Open => COMMAND_OPEN,
                    CommandKind::SelectTrack => COMMAND_SELECT_TRACK,
                    CommandKind::Play => COMMAND_PLAY,
                    CommandKind::Pause => COMMAND_PAUSE,
                    CommandKind::Seek => COMMAND_SEEK,
                    CommandKind::SetSegment => COMMAND_SET_SEGMENT,
                    CommandKind::SetVolume => COMMAND_SET_VOLUME,
                    CommandKind::Stop => COMMAND_STOP,
                    CommandKind::Close => COMMAND_CLOSE,
                    CommandKind::RecoverSink => COMMAND_RECOVER,
                };
                (out.outcome, out.error) = match outcome {
                    CommandOutcome::Completed => (OUTCOME_COMPLETED, OK),
                    CommandOutcome::Cancelled => (OUTCOME_CANCELLED, ERR_CANCELLED),
                    CommandOutcome::Failed(e) => (OUTCOME_FAILED, code(e)),
                };
            }
            SessionEvent::StateChanged {
                generation,
                from,
                to,
            } => {
                out.kind = EVENT_STATE;
                out.generation = generation.get();
                out.from_state = state(from);
                out.state = state(to);
            }
            SessionEvent::Progress {
                generation,
                position,
                buffered_frames,
            } => {
                out.kind = EVENT_PROGRESS;
                out.generation = generation.get();
                out.position = position.into();
                out.buffered_frames = buffered_frames as u64;
            }
            SessionEvent::EndOfStream {
                generation,
                position,
            } => {
                out.kind = EVENT_EOF;
                out.generation = generation.get();
                out.position = position.into();
            }
            SessionEvent::Error { generation, error } => {
                out.kind = EVENT_ERROR;
                out.generation = generation.get();
                out.error = code(error);
            }
        }
        out
    }
}

impl MediaFacetStats {
    pub(crate) fn convert(session_id: u64, t: TransportStats) -> Self {
        // Geometry is capped at 48,000 frames and 4 MiB. Latency is at most 500 ms.
        let g = t.geometry;
        Self {
            session_id,
            generation: t.generation.get(),
            submitted: t.submitted,
            presented: t.presented,
            media_frames: t.media_frames,
            silence_frames: t.silence_frames,
            underruns: t.underruns,
            recoveries: t.recoveries,
            reconnections: t.reconnections,
            invalid_requests: t.invalid_requests,
            discarded_frames: t.discarded_frames,
            latency_ns: t.latency.as_nanos() as u64,
            capacity_frames: g.capacity as u32,
            scratch_frames: g.scratch as u32,
            prefill_frames: g.prefill as u32,
            low_water_frames: g.low_water as u32,
            pcm_bytes: g.pcm_bytes as u32,
            queued_frames: t.queued_frames as u32,
            peak_queued_frames: t.peak_queued_frames as u32,
            staged_frames: t.staged_frames as u32,
            pending_frames: t.pending_frames as u32,
            peak_pending_frames: t.peak_pending_frames as u32,
            priming: t.priming.into(),
            eof: t.eof.into(),
            ..Self::default()
        }
    }
}

#[test]
fn cancelled_command_retains_its_identity() {
    let event = MediaFacetEvent::convert(
        7,
        SessionEvent::CommandFinished {
            request_id: mediafacet_engine::RequestId::new(4).unwrap(),
            kind: CommandKind::Seek,
            outcome: CommandOutcome::Cancelled,
        },
    );
    assert_eq!(
        (event.session_id, event.request_id, event.generation),
        (7, 4, 0)
    );
    assert_eq!(
        (event.outcome, event.error),
        (OUTCOME_CANCELLED, ERR_CANCELLED)
    );
}
