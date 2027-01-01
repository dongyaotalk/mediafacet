//! Symphonia 0.6.1 adapter with bounded block decoding and accurate seek reporting.

use crate::source::{
    BudgetedSource, HintPolicy, IoBudget, OpenOptions, PreparedStream, inspect_and_prepare,
    map_io_error, save_position,
};
use crate::{
    AudioFormat, CapabilityAvailability, CodecKind, ContainerFormat, DecodeError, DecodeLimits,
    DecodedBlock, MAX_CHANNELS, MAX_FRAMES_PER_PACKET, MAX_SAMPLE_RATE, MIN_SAMPLE_RATE,
    ProbeSummary, SeekOutcome, TrackDescriptor, TrackKind, UnavailableReason, query_capability,
};
use mediafacet_core::segment::{SourceId, Track, TrackId};
use mediafacet_core::time::{FrameCount, MediaTime, Rounding, TimeBase};
use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use symphonia::core::codecs::CodecParameters;
use symphonia::core::codecs::audio::well_known::{CODEC_ID_FLAC, CODEC_ID_MP3, CODEC_ID_PCM_S16LE};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::common::Limit;
use symphonia::core::errors::{Error as SymphoniaError, SeekErrorKind};
use symphonia::core::formats::probe::{Hint, Probe, ProbeOptions};
use symphonia::core::formats::well_known::{FORMAT_ID_FLAC, FORMAT_ID_MP3, FORMAT_ID_WAVE};
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, Track as SymTrack};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::Timestamp;
use symphonia::default::codecs::{FlacDecoder, MpaDecoder, PcmDecoder};
use symphonia::default::formats::{FlacReader, MpaReader, WavReader};

#[cfg(feature = "aac")]
use symphonia::core::codecs::audio::well_known::CODEC_ID_AAC;
#[cfg(feature = "aac")]
use symphonia::core::codecs::audio::well_known::profiles::CODEC_PROFILE_AAC_LC;
#[cfg(feature = "aac")]
use symphonia::core::formats::well_known::FORMAT_ID_ISOMP4;
#[cfg(feature = "aac")]
use symphonia::default::codecs::AacDecoder;
#[cfg(feature = "aac")]
use symphonia::default::formats::IsoMp4Reader;

/// Non-destructively probe a seekable source and verify that its selected track can be decoded.
///
/// The caller's reader position is always restored to its original offset before returning,
/// whether probing succeeds or fails.
pub fn probe_reader<R: Read + Seek + Send + Sync>(
    reader: &mut R,
    options: &OpenOptions,
) -> Result<ProbeSummary, DecodeError> {
    options.limits.validate()?;
    let saved_pos = save_position(reader)?;
    let outcome = probe_borrowed(reader, options);
    let restored = reader.seek(SeekFrom::Start(saved_pos));
    match (outcome, restored) {
        (Ok(summary), Ok(_)) => Ok(summary),
        (Err(err), Ok(_)) => Err(err),
        (_, Err(io_err)) => Err(DecodeError::Io(io_err.kind())),
    }
}

fn probe_borrowed<R: Read + Seek + Send + Sync>(
    reader: &mut R,
    options: &OpenOptions,
) -> Result<ProbeSummary, DecodeError> {
    let budget = Arc::new(IoBudget::new(options.limits.max_probe_bytes));
    let prepared = inspect_and_prepare(reader, options.limits, &budget)?;
    let restore = Arc::new(AtomicBool::new(false));
    let source = BudgetedSource::new(
        reader,
        prepared.audio_start,
        prepared.stream_len,
        budget.clone(),
        0,
        restore,
    )?;
    let opened = open_symphonia(Box::new(source), prepared, options, budget)?;
    Ok(opened.summary)
}

/// Pull-based audio decoder enforcing per-operation byte budgets and fixed maximum PCM frame blocks.
pub struct BoundedDecoder {
    format_reader: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    budget: Arc<IoBudget>,
    summary: ProbeSummary,
    limits: DecodeLimits,
    raw_track_id: u32,
    track_time_base: TimeBase,
    track_delay: u32,
    expected_total_frames: Option<u64>,
    min_next_raw_pts: i64,
    decoded_frames_total: u64,
    has_seeked: bool,
    eof: bool,
    pending: PendingFrames,
}

#[derive(Default)]
struct PendingFrames {
    samples: Vec<f32>,
    channels: usize,
    frame_offset: usize,
    total_frames: usize,
    base_frame: i64,
}

impl PendingFrames {
    fn clear(&mut self) {
        self.samples.clear();
        self.frame_offset = 0;
        self.total_frames = 0;
        self.base_frame = 0;
    }

    fn remaining_frames(&self) -> usize {
        self.total_frames.saturating_sub(self.frame_offset)
    }

    fn take_block(
        &mut self,
        max_frames: usize,
        sample_rate: u32,
    ) -> Result<Option<DecodedBlock>, DecodeError> {
        let remaining = self.remaining_frames();
        if remaining == 0 {
            return Ok(None);
        }
        let take = remaining.min(max_frames);
        let start_frame = self
            .base_frame
            .checked_add(
                i64::try_from(self.frame_offset).map_err(|_| DecodeError::CorruptTimestamp)?,
            )
            .ok_or(DecodeError::CorruptTimestamp)?;
        let start = FrameCount::new(start_frame)?.at_rate(sample_rate)?;
        let sample_start = self.frame_offset * self.channels;
        let sample_end = (self.frame_offset + take) * self.channels;
        let samples = self.samples[sample_start..sample_end].to_vec();
        self.frame_offset += take;
        if self.frame_offset >= self.total_frames {
            self.clear();
        }
        let channels = u8::try_from(self.channels).map_err(|_| DecodeError::InvalidData)?;
        Ok(Some(DecodedBlock {
            start,
            frames: FrameCount::new(i64::try_from(take).map_err(|_| DecodeError::InvalidData)?)?,
            channels,
            sample_rate,
            samples,
        }))
    }
}

struct OpenedPipeline<'s> {
    format_reader: Box<dyn FormatReader + 's>,
    decoder: Box<dyn AudioDecoder>,
    summary: ProbeSummary,
    raw_track_id: u32,
    track_time_base: TimeBase,
    track_delay: u32,
    expected_total_frames: Option<u64>,
}

impl BoundedDecoder {
    /// Probe, validate and open an injectable `Read + Seek` source for bounded decoding.
    ///
    /// On failure, restores the reader's original stream position before returning the error.
    pub fn open<R: Read + Seek + Send + Sync + 'static>(
        mut reader: R,
        options: OpenOptions,
    ) -> Result<Self, DecodeError> {
        options.limits.validate()?;
        let saved_pos = save_position(&mut reader)?;
        let budget = Arc::new(IoBudget::new(options.limits.max_probe_bytes));
        let prepared = match inspect_and_prepare(&mut reader, options.limits, &budget) {
            Ok(prep) => prep,
            Err(err) => {
                let _ = reader.seek(SeekFrom::Start(saved_pos));
                return Err(err);
            }
        };
        let restore_on_drop = Arc::new(AtomicBool::new(true));
        let source = BudgetedSource::new(
            reader,
            prepared.audio_start,
            prepared.stream_len,
            budget.clone(),
            saved_pos,
            restore_on_drop.clone(),
        )?;
        let opened = open_symphonia(Box::new(source), prepared, &options, budget.clone())?;
        restore_on_drop.store(false, Ordering::Relaxed);
        let min_next_raw_pts = -i64::from(opened.track_delay);
        Ok(Self {
            format_reader: opened.format_reader,
            decoder: opened.decoder,
            budget,
            summary: opened.summary,
            limits: options.limits,
            raw_track_id: opened.raw_track_id,
            track_time_base: opened.track_time_base,
            track_delay: opened.track_delay,
            expected_total_frames: opened.expected_total_frames,
            min_next_raw_pts,
            decoded_frames_total: 0,
            has_seeked: false,
            eof: false,
            pending: PendingFrames::default(),
        })
    }

    pub fn summary(&self) -> &ProbeSummary {
        &self.summary
    }

    pub fn tracks(&self) -> &[TrackDescriptor] {
        &self.summary.tracks
    }

    pub fn selected_track(&self) -> &TrackDescriptor {
        self.summary
            .tracks
            .iter()
            .find(|t| t.track.id == self.summary.selected_track)
            .expect("selected track is present in summary")
    }

    pub fn format(&self) -> AudioFormat {
        self.summary.format
    }

    pub fn limits(&self) -> DecodeLimits {
        self.limits
    }

    pub fn bytes_read(&self) -> u64 {
        self.budget.total_bytes_read()
    }

    /// Decode and return the next PCM block of at most `limits.max_frames_per_block` frames.
    ///
    /// Returns `Ok(None)` at clean end-of-stream.
    pub fn decode_next(&mut self) -> Result<Option<DecodedBlock>, DecodeError> {
        if let Some(block) = self.pending.take_block(
            self.limits.max_frames_per_block,
            self.summary.format.sample_rate,
        )? {
            return Ok(Some(block));
        }
        if self.read_packet(None)?.is_none() {
            return Ok(None);
        }
        self.pending.take_block(
            self.limits.max_frames_per_block,
            self.summary.format.sample_rate,
        )
    }

    /// Decode one whole codec packet into the producer's fixed scratch buffer.
    /// Returns its source timestamp and frame count. Unlike `decode_next`, this
    /// never fills PendingFrames or creates an intermediate interleaved copy.
    /// Do not switch modes with pending PCM. A packet too large for the budget
    /// consumes that packet and fails the stream before writing to the slice.
    pub fn decode_packet_into(
        &mut self,
        interleaved: &mut [f32],
    ) -> Result<Option<(MediaTime, usize)>, DecodeError> {
        if self.pending.remaining_frames() != 0
            || interleaved.is_empty()
            || !interleaved
                .len()
                .is_multiple_of(usize::from(self.summary.format.channels))
        {
            return Err(DecodeError::InvalidLimits);
        }
        self.read_packet(Some(interleaved))
    }

    fn read_packet(
        &mut self,
        target: Option<&mut [f32]>,
    ) -> Result<Option<(MediaTime, usize)>, DecodeError> {
        if self.eof {
            return Ok(None);
        }

        loop {
            self.budget.reset_phase(self.limits.max_packet_read_bytes);
            let packet = match self.format_reader.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => {
                    self.eof = true;
                    self.verify_clean_eof()?;
                    return Ok(None);
                }
                Err(err) => return Err(map_symphonia_error(err, &self.budget)),
            };

            if packet.track_id != self.raw_track_id {
                continue;
            }

            let raw_pts = packet.pts.get();
            let raw_dts = packet.dts.get();
            let min_allowed = -i64::from(self.track_delay);
            if raw_pts < raw_dts || raw_pts < min_allowed || raw_pts < self.min_next_raw_pts {
                return Err(DecodeError::CorruptTimestamp);
            }

            let audio_buf = self
                .decoder
                .decode(&packet)
                .map_err(|err| map_symphonia_error(err, &self.budget))?;

            let frames = audio_buf.frames();
            self.min_next_raw_pts = raw_pts
                .checked_add(1)
                .ok_or(DecodeError::CorruptTimestamp)?;

            if frames == 0 {
                continue;
            }
            if frames > MAX_FRAMES_PER_PACKET {
                return Err(DecodeError::BudgetExceeded {
                    limit: MAX_FRAMES_PER_PACKET as u64,
                });
            }

            let effective_pts = packet
                .pts
                .checked_add(packet.trim_start)
                .ok_or(DecodeError::CorruptTimestamp)?;
            if effective_pts.is_negative() {
                return Err(DecodeError::CorruptTimestamp);
            }
            let effective_time = MediaTime::new(effective_pts.get(), self.track_time_base)?;
            let start_frame = effective_time
                .to_frames(self.summary.format.sample_rate, Rounding::Nearest)?
                .get();
            if let Some(expected_total) = self.expected_total_frames {
                let total_i64 =
                    i64::try_from(expected_total).map_err(|_| DecodeError::CorruptTimestamp)?;
                if start_frame > total_i64 {
                    return Err(DecodeError::CorruptTimestamp);
                }
            }

            let spec = audio_buf.spec();
            let channels = spec.channels().count();
            if spec.rate() != self.summary.format.sample_rate
                || channels != usize::from(self.summary.format.channels)
            {
                return Err(DecodeError::InvalidData);
            }

            self.decoded_frames_total = self
                .decoded_frames_total
                .checked_add(frames as u64)
                .ok_or(DecodeError::CorruptTimestamp)?;

            if let Some(target) = target {
                let count = frames * channels;
                if count > target.len() {
                    return Err(DecodeError::BudgetExceeded {
                        limit: (target.len() / channels) as u64,
                    });
                }
                audio_buf.copy_to_slice_interleaved::<f32, _>(&mut target[..count]);
            } else {
                self.pending.samples.clear();
                audio_buf.copy_to_vec_interleaved::<f32>(&mut self.pending.samples);
                self.pending.channels = channels;
                self.pending.frame_offset = 0;
                self.pending.total_frames = frames;
                self.pending.base_frame = start_frame;
            }
            return Ok(Some((
                FrameCount::new(start_frame)?.at_rate(self.summary.format.sample_rate)?,
                frames,
            )));
        }
    }

    /// Seek in accurate packet mode, trimming the WAV prefix for block readers.
    pub fn seek(&mut self, target: MediaTime) -> Result<SeekOutcome, DecodeError> {
        self.seek_impl(target, true)
    }

    /// Land on a packet boundary without decoding a WAV prefix into PendingFrames.
    /// The caller of `decode_packet_into` trims in its own scratch buffer.
    pub fn seek_packet(&mut self, target: MediaTime) -> Result<SeekOutcome, DecodeError> {
        self.seek_impl(target, false)
    }

    fn seek_impl(&mut self, target: MediaTime, trim_wav: bool) -> Result<SeekOutcome, DecodeError> {
        if let Some(duration) = self.selected_track().track.duration
            && target > duration
        {
            return Err(DecodeError::OutOfBounds);
        }

        let target_in_track = target.rescale(self.track_time_base, Rounding::Floor)?;
        self.budget.reset_phase(self.limits.max_packet_read_bytes);
        let seeked = self
            .format_reader
            .seek(
                SeekMode::Accurate,
                SeekTo::Timestamp {
                    ts: Timestamp::new(target_in_track.ticks()),
                    track_id: self.raw_track_id,
                },
            )
            .map_err(|err| map_symphonia_error(err, &self.budget))?;

        self.decoder.reset();
        self.pending.clear();
        self.eof = false;
        self.has_seeked = true;
        self.min_next_raw_pts = seeked.actual_ts.get();

        let landed_ticks = seeked.actual_ts.get().max(0);
        let sample_base = TimeBase::from_rate(self.summary.format.sample_rate)?;
        let mut landed = MediaTime::new(landed_ticks, self.track_time_base)?
            .rescale(sample_base, Rounding::Floor)?;

        // Symphonia's WavReader aligns seeks to its synthetic packet boundary; trim the single
        // containing PCM packet so WAV seeking lands accurately at the requested input frame.
        if trim_wav && self.summary.container == ContainerFormat::Wav {
            let target_ticks = target_in_track.ticks();
            if target_ticks > landed_ticks {
                let mut to_skip = usize::try_from(target_ticks - landed_ticks)
                    .map_err(|_| DecodeError::CorruptTimestamp)?;
                while to_skip > 0 {
                    let Some(block) = self.decode_next()? else {
                        self.eof = true;
                        break;
                    };
                    let block_frames = block.frames.get() as usize;
                    if block_frames <= to_skip {
                        to_skip -= block_frames;
                    } else {
                        let channels = usize::from(block.channels);
                        let keep_samples = block.samples[to_skip * channels..].to_vec();
                        let remaining_frames = block_frames - to_skip;
                        let remainder_start = block
                            .start
                            .to_frames(block.sample_rate, Rounding::Floor)?
                            .get()
                            + to_skip as i64;
                        let mut combined = keep_samples;
                        combined.extend_from_slice(
                            &self.pending.samples[self.pending.frame_offset * channels..],
                        );
                        let combined_frames = remaining_frames + self.pending.remaining_frames();
                        self.pending.samples = combined;
                        self.pending.channels = channels;
                        self.pending.frame_offset = 0;
                        self.pending.total_frames = combined_frames;
                        self.pending.base_frame = remainder_start;
                        to_skip = 0;
                    }
                }
                landed = MediaTime::new(target_ticks, self.track_time_base)?
                    .rescale(sample_base, Rounding::Floor)?;
            }
        }

        Ok(SeekOutcome {
            requested: target,
            landed,
        })
    }

    fn verify_clean_eof(&mut self) -> Result<(), DecodeError> {
        if !self.has_seeked {
            if self.summary.container == ContainerFormat::Wav
                && let Some(expected) = self.expected_total_frames
                && self.decoded_frames_total < expected
            {
                return Err(DecodeError::Truncated);
            }
            if self.summary.container == ContainerFormat::Flac {
                let fin = self.decoder.finalize();
                if fin.verify_ok == Some(false) {
                    return Err(DecodeError::Truncated);
                }
            }
        }
        Ok(())
    }
}

fn build_probe(limits: DecodeLimits) -> Probe {
    let opts = ProbeOptions {
        max_probe_depth: u32::try_from(limits.max_probe_bytes).unwrap_or(u32::MAX),
        max_score_depth: u16::try_from(limits.max_probe_bytes.min(16 * 1024)).unwrap_or(16 * 1024),
    };
    let mut probe = Probe::new_with_options(&opts);
    probe.register_format::<WavReader<'_>>();
    probe.register_format::<FlacReader<'_>>();
    probe.register_format::<MpaReader<'_>>();
    #[cfg(feature = "aac")]
    probe.register_format::<IsoMp4Reader<'_>>();
    probe
}

fn build_codecs() -> CodecRegistry {
    let mut registry = CodecRegistry::new();
    registry.register_audio_decoder::<PcmDecoder>();
    registry.register_audio_decoder::<FlacDecoder>();
    registry.register_audio_decoder::<MpaDecoder>();
    #[cfg(feature = "aac")]
    registry.register_audio_decoder::<AacDecoder>();
    registry
}

fn map_container(
    format_id: symphonia::core::formats::FormatId,
) -> Result<ContainerFormat, DecodeError> {
    if format_id == FORMAT_ID_WAVE {
        Ok(ContainerFormat::Wav)
    } else if format_id == FORMAT_ID_FLAC {
        Ok(ContainerFormat::Flac)
    } else if format_id == FORMAT_ID_MP3 {
        Ok(ContainerFormat::Mp3)
    } else {
        #[cfg(feature = "aac")]
        if format_id == FORMAT_ID_ISOMP4 {
            return Ok(ContainerFormat::IsoMp4);
        }
        Err(DecodeError::UnsupportedContainer)
    }
}

fn map_symphonia_error(err: SymphoniaError, budget: &IoBudget) -> DecodeError {
    if let Some(limit) = budget.exceeded_limit() {
        return DecodeError::BudgetExceeded { limit };
    }
    match err {
        SymphoniaError::IoError(io_err) => map_io_error(&io_err, budget),
        SymphoniaError::LimitError(_) => DecodeError::BudgetExceeded {
            limit: budget.total_bytes_read(),
        },
        SymphoniaError::SeekError(SeekErrorKind::OutOfRange) => DecodeError::OutOfBounds,
        SymphoniaError::SeekError(SeekErrorKind::Unseekable | SeekErrorKind::ForwardOnly) => {
            DecodeError::Unseekable
        }
        SymphoniaError::SeekError(SeekErrorKind::InvalidTrack) => DecodeError::NoSupportedTrack,
        SymphoniaError::Unsupported(_) => DecodeError::UnsupportedCodec,
        SymphoniaError::DecodeError(_) | SymphoniaError::ResetRequired => DecodeError::InvalidData,
        _ => DecodeError::InvalidData,
    }
}

fn open_symphonia<'s, R: Read + Seek + Send + Sync + 's>(
    source: Box<BudgetedSource<R>>,
    prepared: PreparedStream,
    options: &OpenOptions,
    budget: Arc<IoBudget>,
) -> Result<OpenedPipeline<'s>, DecodeError> {
    let mss = MediaSourceStream::new(source, MediaSourceStreamOptions::default());
    let probe = build_probe(options.limits);
    let mut hint = Hint::new();
    if let Some(ext) = options.hint.extension() {
        hint.with_extension(ext);
    }
    let meta_limit = usize::try_from(options.limits.max_metadata_bytes).unwrap_or(usize::MAX);
    let meta_opts = MetadataOptions::default()
        .limit_tag_bytes(Limit::Maximum(meta_limit))
        .limit_visual_bytes(Limit::Maximum(meta_limit));

    let format_reader = probe
        .probe(&hint, mss, FormatOptions::default(), meta_opts)
        .map_err(|err| {
            if let Some(limit) = budget.exceeded_limit() {
                return DecodeError::BudgetExceeded { limit };
            }
            match err {
                SymphoniaError::Unsupported(_) => DecodeError::UnsupportedContainer,
                other => map_symphonia_error(other, &budget),
            }
        })?;

    let container = map_container(format_reader.format_info().format)?;
    let extension_mismatch = options
        .hint
        .extension()
        .is_some_and(|ext| !container.matches_extension(ext));
    if extension_mismatch && options.hint.policy() == HintPolicy::StrictExtension {
        return Err(DecodeError::ExtensionMismatch {
            hinted: options.hint.extension().unwrap_or_default().to_owned(),
            detected: container,
        });
    }

    let raw_tracks = format_reader.tracks();
    if raw_tracks.is_empty() {
        return Err(DecodeError::NoSupportedTrack);
    }

    let codecs = build_codecs();
    let decoder_opts = AudioDecoderOptions::default().gapless(true).verify(true);

    let mut descriptors = Vec::with_capacity(raw_tracks.len());
    let mut selected_idx: Option<usize> = None;
    let mut selected_is_default = false;
    let mut selected_decoder: Option<Box<dyn AudioDecoder>> = None;
    let mut first_audio_error: Option<DecodeError> = None;

    for (idx, raw) in raw_tracks.iter().enumerate() {
        let track_id = TrackId::new((idx + 1) as u64)?;
        let is_default = raw
            .flags
            .contains(symphonia::core::formats::TrackFlags::DEFAULT);
        match &raw.codec_params {
            Some(CodecParameters::Video(_)) => {
                // v0.1 rejects video-only and video-bearing containers.
                return Err(DecodeError::NoSupportedTrack);
            }
            Some(CodecParameters::Subtitle(_)) => {
                descriptors.push(TrackDescriptor {
                    track: Track {
                        source: options.source_id,
                        id: track_id,
                        duration: None,
                    },
                    raw_id: raw.id,
                    kind: TrackKind::Subtitle,
                    format: None,
                    availability: CapabilityAvailability::Unavailable(
                        UnavailableReason::UnsupportedCombination,
                    ),
                    is_default,
                });
            }
            None => {
                descriptors.push(TrackDescriptor {
                    track: Track {
                        source: options.source_id,
                        id: track_id,
                        duration: None,
                    },
                    raw_id: raw.id,
                    kind: TrackKind::Unknown,
                    format: None,
                    availability: CapabilityAvailability::Unavailable(
                        UnavailableReason::UnsupportedCombination,
                    ),
                    is_default,
                });
            }
            Some(CodecParameters::Audio(audio_params)) => {
                match validate_and_build_audio_track(
                    container,
                    options.source_id,
                    track_id,
                    raw,
                    audio_params,
                    &codecs,
                    &decoder_opts,
                    &budget,
                ) {
                    Ok((descriptor, decoder)) => {
                        if selected_idx.is_none() || (is_default && !selected_is_default) {
                            selected_idx = Some(idx);
                            selected_is_default = is_default;
                            selected_decoder = Some(decoder);
                        }
                        descriptors.push(descriptor);
                    }
                    Err((err, reason)) => {
                        if first_audio_error.is_none() {
                            first_audio_error = Some(err);
                        }
                        descriptors.push(TrackDescriptor {
                            track: Track {
                                source: options.source_id,
                                id: track_id,
                                duration: None,
                            },
                            raw_id: raw.id,
                            kind: TrackKind::Audio,
                            format: None,
                            availability: CapabilityAvailability::Unavailable(reason),
                            is_default,
                        });
                    }
                }
            }
            Some(_) => {
                descriptors.push(TrackDescriptor {
                    track: Track {
                        source: options.source_id,
                        id: track_id,
                        duration: None,
                    },
                    raw_id: raw.id,
                    kind: TrackKind::Unknown,
                    format: None,
                    availability: CapabilityAvailability::Unavailable(
                        UnavailableReason::UnsupportedCombination,
                    ),
                    is_default,
                });
            }
        }
    }

    let (idx, decoder) = match (selected_idx, selected_decoder) {
        (Some(i), Some(dec)) => (i, dec),
        _ => return Err(first_audio_error.unwrap_or(DecodeError::NoSupportedTrack)),
    };

    let raw = &raw_tracks[idx];
    let raw_track_id = raw.id;
    let track_delay = raw.delay.unwrap_or(0);
    let selected_desc = descriptors[idx];
    let format = selected_desc.format.ok_or(DecodeError::NoSupportedTrack)?;
    let track_time_base = match raw.time_base {
        Some(tb) => TimeBase::new(tb.numer.get(), tb.denom.get())?,
        None => TimeBase::from_rate(format.sample_rate)?,
    };

    // For WAV, verify exact frame count against declared data chunk bytes.
    let expected_total_frames = if container == ContainerFormat::Wav {
        let bytes_per_frame = u64::from(format.channels) * 2;
        if let Some(data_bytes) = prepared.wav_data_bytes {
            if !data_bytes.is_multiple_of(bytes_per_frame) {
                return Err(DecodeError::Truncated);
            }
            Some(data_bytes / bytes_per_frame)
        } else {
            raw.num_frames
        }
    } else {
        raw.num_frames
    };

    let summary = ProbeSummary {
        container,
        tracks: descriptors,
        selected_track: selected_desc.track.id,
        format,
        extension_mismatch,
        bytes_read: budget.total_bytes_read(),
    };

    Ok(OpenedPipeline {
        format_reader,
        decoder,
        summary,
        raw_track_id,
        track_time_base,
        track_delay,
        expected_total_frames,
    })
}

#[allow(clippy::too_many_arguments)]
fn validate_and_build_audio_track(
    container: ContainerFormat,
    source_id: SourceId,
    track_id: TrackId,
    raw: &SymTrack,
    params: &symphonia::core::codecs::audio::AudioCodecParameters,
    codecs: &CodecRegistry,
    decoder_opts: &AudioDecoderOptions,
    budget: &IoBudget,
) -> Result<(TrackDescriptor, Box<dyn AudioDecoder>), (DecodeError, UnavailableReason)> {
    let codec = match (container, params.codec) {
        (ContainerFormat::Wav, CODEC_ID_PCM_S16LE) => CodecKind::PcmS16Le,
        (ContainerFormat::Flac, CODEC_ID_FLAC) => CodecKind::Flac,
        (ContainerFormat::Mp3, CODEC_ID_MP3) => CodecKind::Mp3,
        #[cfg(feature = "aac")]
        (ContainerFormat::IsoMp4, CODEC_ID_AAC) => {
            if let Some(profile) = params.profile
                && profile != CODEC_PROFILE_AAC_LC
            {
                return Err((
                    DecodeError::UnsupportedCodec,
                    UnavailableReason::UnsupportedProfile,
                ));
            }
            CodecKind::AacLc
        }
        _ => {
            return Err((
                DecodeError::UnsupportedCodec,
                UnavailableReason::UnsupportedCombination,
            ));
        }
    };

    if let CapabilityAvailability::Unavailable(reason) = query_capability(container, codec) {
        return Err((DecodeError::UnsupportedCodec, reason));
    }

    let decoder = codecs
        .make_audio_decoder(params, decoder_opts)
        .map_err(|err| {
            (
                map_symphonia_error(err, budget),
                UnavailableReason::UnsupportedProfile,
            )
        })?;

    let resolved = decoder.codec_params();
    let sample_rate = resolved.sample_rate.or(params.sample_rate).unwrap_or(0);
    let channels = resolved
        .channels
        .as_ref()
        .or(params.channels.as_ref())
        .map_or(0, |ch| ch.count());
    let bits_per_sample = resolved.bits_per_sample.or(params.bits_per_sample);

    if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate)
        || channels == 0
        || channels > MAX_CHANNELS
    {
        return Err((
            DecodeError::UnsupportedAudioSpec {
                sample_rate,
                channels,
                bits_per_sample,
            },
            UnavailableReason::UnsupportedProfile,
        ));
    }

    let validated_bps = match codec {
        CodecKind::PcmS16Le => {
            if bits_per_sample != Some(16) {
                return Err((
                    DecodeError::UnsupportedAudioSpec {
                        sample_rate,
                        channels,
                        bits_per_sample,
                    },
                    UnavailableReason::UnsupportedProfile,
                ));
            }
            Some(16)
        }
        CodecKind::Flac => match bits_per_sample {
            Some(16) => Some(16),
            Some(24) => Some(24),
            other => {
                return Err((
                    DecodeError::UnsupportedAudioSpec {
                        sample_rate,
                        channels,
                        bits_per_sample: other,
                    },
                    UnavailableReason::UnsupportedProfile,
                ));
            }
        },
        CodecKind::Mp3 | CodecKind::AacLc => None,
    };

    let duration = compute_track_duration(raw, sample_rate)
        .map_err(|err| (err, UnavailableReason::UnsupportedProfile))?;

    let format = AudioFormat {
        container,
        codec,
        sample_rate,
        channels: channels as u8,
        bits_per_sample: validated_bps,
    };
    let descriptor = TrackDescriptor {
        track: Track {
            source: source_id,
            id: track_id,
            duration,
        },
        raw_id: raw.id,
        kind: TrackKind::Audio,
        format: Some(format),
        availability: CapabilityAvailability::Available,
        is_default: raw
            .flags
            .contains(symphonia::core::formats::TrackFlags::DEFAULT),
    };
    Ok((descriptor, decoder))
}

fn compute_track_duration(
    raw: &SymTrack,
    sample_rate: u32,
) -> Result<Option<MediaTime>, DecodeError> {
    if let Some(frames) = raw.num_frames {
        let ticks = i64::try_from(frames).map_err(|_| DecodeError::CorruptTimestamp)?;
        let count = FrameCount::new(ticks)?;
        return Ok(Some(count.at_rate(sample_rate)?));
    }
    if let (Some(dur), Some(tb)) = (raw.duration, raw.time_base) {
        let ticks = i64::try_from(dur.get()).map_err(|_| DecodeError::CorruptTimestamp)?;
        let base = TimeBase::new(tb.numer.get(), tb.denom.get())?;
        return Ok(Some(MediaTime::new(ticks, base)?));
    }
    Ok(None)
}
