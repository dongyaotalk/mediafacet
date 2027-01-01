//! Bounded local audio probing and decoding for MediaFacet.
//!
//! Public types are independent of the underlying decoder backend so callers
//! depend only on MediaFacet's timeline, capability and error contracts.

pub mod decode;
pub mod source;

pub use decode::{BoundedDecoder, probe_reader};
pub use source::{CountingReader, HintPolicy, OpenOptions, ReaderCounters, SourceHint};

use mediafacet_core::TimelineError;
use mediafacet_core::segment::{Track, TrackId};
use mediafacet_core::time::{FrameCount, MediaTime, Rounding};
use std::fmt;

/// Minimum supported PCM sample rate in Hz for the v0.1 baseline.
pub const MIN_SAMPLE_RATE: u32 = 8_000;
/// Maximum supported PCM sample rate in Hz for the v0.1 baseline.
pub const MAX_SAMPLE_RATE: u32 = 96_000;
/// Maximum supported channel count (mono or stereo) for the v0.1 baseline.
pub const MAX_CHANNELS: usize = 2;
/// Hard ceiling on frames accepted from a single codec packet.
pub const MAX_FRAMES_PER_PACKET: usize = 16_384;
/// Hard ceiling on leading ID3v2 header skip length (1 MiB).
pub const HARD_ID3_SKIP_LIMIT: u64 = 1024 * 1024;

/// Container formats explicitly recognized by MediaFacet's capability matrix.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ContainerFormat {
    Wav,
    Flac,
    Mp3,
    IsoMp4,
}

impl ContainerFormat {
    /// Lowercase canonical filename extensions (without leading dot) for this container.
    pub const fn canonical_extensions(self) -> &'static [&'static str] {
        match self {
            Self::Wav => &["wav", "wave"],
            Self::Flac => &["flac"],
            Self::Mp3 => &["mp3"],
            Self::IsoMp4 => &["m4a", "mp4"],
        }
    }

    /// Returns `true` when `ext` (case-insensitive, with or without leading `.`) matches this container.
    pub fn matches_extension(self, ext: &str) -> bool {
        let normalized = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        self.canonical_extensions()
            .iter()
            .any(|candidate| *candidate == normalized)
    }
}

/// Audio codecs explicitly classified by MediaFacet's capability matrix.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CodecKind {
    PcmS16Le,
    Flac,
    Mp3,
    AacLc,
}

/// Structured reason explaining why a format or track is unavailable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnavailableReason {
    FeatureDisabled,
    UnsupportedCombination,
    UnsupportedProfile,
    VideoNotSupported,
    EncryptedOrDrm,
}

/// Availability status for a container/codec pair or track.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CapabilityAvailability {
    Available,
    Unavailable(UnavailableReason),
}

/// Declarative entry describing one container and codec combination.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FormatCapability {
    pub container: ContainerFormat,
    pub codec: CodecKind,
    pub bit_depths: &'static [u8],
    pub lossy: bool,
    pub availability: CapabilityAvailability,
    pub notes: &'static str,
}

#[cfg(feature = "aac")]
const AAC_AVAILABILITY: CapabilityAvailability = CapabilityAvailability::Available;
#[cfg(not(feature = "aac"))]
const AAC_AVAILABILITY: CapabilityAvailability =
    CapabilityAvailability::Unavailable(UnavailableReason::FeatureDisabled);

/// Explicit container × codec capability matrix for this build configuration.
pub const CAPABILITY_MATRIX: &[FormatCapability] = &[
    FormatCapability {
        container: ContainerFormat::Wav,
        codec: CodecKind::PcmS16Le,
        bit_depths: &[16],
        lossy: false,
        availability: CapabilityAvailability::Available,
        notes: "RIFF WAVE with signed 16-bit little-endian PCM, 1-2 channels, 8-96 kHz",
    },
    FormatCapability {
        container: ContainerFormat::Flac,
        codec: CodecKind::Flac,
        bit_depths: &[16, 24],
        lossy: false,
        availability: CapabilityAvailability::Available,
        notes: "Native FLAC 16-bit or 24-bit lossless, 1-2 channels, 8-96 kHz",
    },
    FormatCapability {
        container: ContainerFormat::Mp3,
        codec: CodecKind::Mp3,
        bit_depths: &[],
        lossy: true,
        availability: CapabilityAvailability::Available,
        notes: "MPEG Audio Layer III CBR and VBR, 1-2 channels, 8-96 kHz",
    },
    FormatCapability {
        container: ContainerFormat::IsoMp4,
        codec: CodecKind::AacLc,
        bit_depths: &[],
        lossy: true,
        availability: AAC_AVAILABILITY,
        notes: "Conditional ISO/MP4 audio-only AAC-LC (1024-sample frame) behind the `aac` feature; HE-AAC/SBR and video tracks rejected",
    },
];

/// Query availability for a `(ContainerFormat, CodecKind)` pair in this build.
pub fn query_capability(container: ContainerFormat, codec: CodecKind) -> CapabilityAvailability {
    CAPABILITY_MATRIX
        .iter()
        .find(|entry| entry.container == container && entry.codec == codec)
        .map_or(
            CapabilityAvailability::Unavailable(UnavailableReason::UnsupportedCombination),
            |entry| entry.availability,
        )
}

/// Negotiated audio format of a selected track.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioFormat {
    pub container: ContainerFormat,
    pub codec: CodecKind,
    pub sample_rate: u32,
    pub channels: u8,
    pub bits_per_sample: Option<u8>,
}

/// High-level media kind reported for each container track.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrackKind {
    Audio,
    Video,
    Subtitle,
    Unknown,
}

/// Per-track metadata and support classification returned by probing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TrackDescriptor {
    pub track: Track,
    pub raw_id: u32,
    pub kind: TrackKind,
    pub format: Option<AudioFormat>,
    pub availability: CapabilityAvailability,
    pub is_default: bool,
}

/// Summary produced by non-destructive probing or opening a source.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProbeSummary {
    pub container: ContainerFormat,
    pub tracks: Vec<TrackDescriptor>,
    pub selected_track: TrackId,
    pub format: AudioFormat,
    pub extension_mismatch: bool,
    pub bytes_read: u64,
}

/// Explicit byte and frame budgets enforced on every probe, decode and seek step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DecodeLimits {
    /// Maximum source bytes read during probe/open.
    pub max_probe_bytes: u64,
    /// Maximum allowed metadata tag/block byte size.
    pub max_metadata_bytes: u64,
    /// Maximum source bytes read during a single decode step or seek.
    pub max_packet_read_bytes: u64,
    /// Hard maximum number of PCM frames returned by one `decode_next` call.
    pub max_frames_per_block: usize,
}

impl Default for DecodeLimits {
    fn default() -> Self {
        Self {
            max_probe_bytes: 256 * 1024,
            max_metadata_bytes: 64 * 1024,
            max_packet_read_bytes: 512 * 1024,
            max_frames_per_block: 1024,
        }
    }
}

impl DecodeLimits {
    /// Validate that all configured limits are positive and within safe hard ceilings.
    pub fn validate(self) -> Result<(), DecodeError> {
        const MAX_IO_LIMIT: u64 = 16 * 1024 * 1024;
        if !(64..=MAX_IO_LIMIT).contains(&self.max_probe_bytes)
            || self.max_metadata_bytes > HARD_ID3_SKIP_LIMIT
            || !(1024..=MAX_IO_LIMIT).contains(&self.max_packet_read_bytes)
            || !(1..=MAX_FRAMES_PER_PACKET).contains(&self.max_frames_per_block)
        {
            return Err(DecodeError::InvalidLimits);
        }
        Ok(())
    }
}

/// A bounded block of interleaved normalized `f32` PCM samples.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedBlock {
    pub start: MediaTime,
    pub frames: FrameCount,
    pub channels: u8,
    pub sample_rate: u32,
    pub samples: Vec<f32>,
}

impl DecodedBlock {
    /// Exact exclusive end timestamp of this block in sample-rate units.
    pub fn end(&self) -> Result<MediaTime, DecodeError> {
        let start_frames = self.start.to_frames(self.sample_rate, Rounding::Floor)?;
        let end_frames = start_frames.checked_add(self.frames)?;
        Ok(end_frames.at_rate(self.sample_rate)?)
    }
}

/// Requested and actual landed position returned by [`BoundedDecoder::seek`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SeekOutcome {
    pub requested: MediaTime,
    pub landed: MediaTime,
}

/// Typed, terminal or recoverable errors returned by probing, decoding and seeking.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DecodeError {
    InvalidLimits,
    EmptySource,
    Unseekable,
    Io(std::io::ErrorKind),
    BudgetExceeded {
        limit: u64,
    },
    MetadataTooLarge {
        size: u64,
        limit: u64,
    },
    ExtensionMismatch {
        hinted: String,
        detected: ContainerFormat,
    },
    UnsupportedContainer,
    UnsupportedCodec,
    UnsupportedAudioSpec {
        sample_rate: u32,
        channels: usize,
        bits_per_sample: Option<u32>,
    },
    NoSupportedTrack,
    Truncated,
    InvalidData,
    CorruptTimestamp,
    OutOfBounds,
    Timeline(TimelineError),
}

impl From<TimelineError> for DecodeError {
    fn from(value: TimelineError) -> Self {
        Self::Timeline(value)
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLimits => f.write_str("invalid decode resource limits"),
            Self::EmptySource => f.write_str("media source is empty"),
            Self::Unseekable => f.write_str("media source is not seekable"),
            Self::Io(kind) => write!(f, "I/O error while reading media source: {kind:?}"),
            Self::BudgetExceeded { limit } => {
                write!(f, "media source read exceeded budget of {limit} bytes")
            }
            Self::MetadataTooLarge { size, limit } => {
                write!(f, "metadata size {size} exceeds limit of {limit} bytes")
            }
            Self::ExtensionMismatch { hinted, detected } => {
                write!(
                    f,
                    "extension hint '{hinted}' does not match detected container {detected:?}"
                )
            }
            Self::UnsupportedContainer => f.write_str("unsupported container format"),
            Self::UnsupportedCodec => f.write_str("unsupported audio codec or profile"),
            Self::UnsupportedAudioSpec {
                sample_rate,
                channels,
                bits_per_sample,
            } => write!(
                f,
                "unsupported audio spec: {sample_rate} Hz, {channels} ch, bits={bits_per_sample:?}"
            ),
            Self::NoSupportedTrack => f.write_str("container has no supported audio track"),
            Self::Truncated => f.write_str("media container or bitstream is truncated"),
            Self::InvalidData => f.write_str("malformed media container or bitstream"),
            Self::CorruptTimestamp => f.write_str("corrupt or non-monotonic media timestamp"),
            Self::OutOfBounds => f.write_str("seek target exceeds known track duration"),
            Self::Timeline(err) => write!(f, "timeline error: {err}"),
        }
    }
}

impl std::error::Error for DecodeError {}
