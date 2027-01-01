//! Injectable `Read + Seek` sources, read budgets and bounded header pre-checks.

use crate::{DecodeError, DecodeLimits, HARD_ID3_SKIP_LIMIT};
use mediafacet_core::segment::SourceId;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use symphonia::core::io::MediaSource;

/// Policy governing how an optional filename extension hint interacts with content probing.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HintPolicy {
    /// Detect format from stream contents and report mismatch in `ProbeSummary::extension_mismatch`.
    #[default]
    ContentFirst,
    /// Reject the stream with [`DecodeError::ExtensionMismatch`] when the hint disagrees with content.
    StrictExtension,
}

/// Optional caller-supplied routing hint. Never proves a stream is valid or decodable.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SourceHint {
    extension: Option<String>,
    policy: HintPolicy,
}

impl SourceHint {
    pub fn new() -> Self {
        Self::default()
    }

    /// Attach a filename extension hint (with or without a leading `.`).
    pub fn with_extension(mut self, extension: impl AsRef<str>) -> Self {
        let trimmed = extension
            .as_ref()
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase();
        self.extension = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
        self
    }

    pub fn with_policy(mut self, policy: HintPolicy) -> Self {
        self.policy = policy;
        self
    }

    pub fn extension(&self) -> Option<&str> {
        self.extension.as_deref()
    }

    pub fn policy(&self) -> HintPolicy {
        self.policy
    }
}

/// Options supplied when probing or opening a seekable media source.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenOptions {
    pub source_id: SourceId,
    pub hint: SourceHint,
    pub limits: DecodeLimits,
}

impl Default for OpenOptions {
    fn default() -> Self {
        Self {
            source_id: SourceId::new(1).expect("1 is nonzero"),
            hint: SourceHint::default(),
            limits: DecodeLimits::default(),
        }
    }
}

/// Shared atomic counters observed on a [`CountingReader`].
#[derive(Clone, Debug, Default)]
pub struct ReaderCounters {
    bytes_read: Arc<AtomicU64>,
    read_calls: Arc<AtomicU64>,
    seek_calls: Arc<AtomicU64>,
    last_position: Arc<AtomicU64>,
}

impl ReaderCounters {
    pub fn bytes_read(&self) -> u64 {
        self.bytes_read.load(Ordering::Relaxed)
    }

    pub fn read_calls(&self) -> u64 {
        self.read_calls.load(Ordering::Relaxed)
    }

    pub fn seek_calls(&self) -> u64 {
        self.seek_calls.load(Ordering::Relaxed)
    }

    pub fn last_position(&self) -> u64 {
        self.last_position.load(Ordering::Relaxed)
    }
}

/// Injectable `Read + Seek` wrapper for testing byte budgets, short reads and cursor restoration.
#[derive(Debug)]
pub struct CountingReader<R> {
    inner: R,
    counters: ReaderCounters,
    max_read_chunk: Option<usize>,
}

impl<R> CountingReader<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            counters: ReaderCounters::default(),
            max_read_chunk: None,
        }
    }

    /// Cap every individual `read` call to at most `chunk` bytes to simulate short reads.
    pub fn with_max_read_chunk(mut self, chunk: usize) -> Self {
        self.max_read_chunk = Some(chunk.max(1));
        self
    }

    pub fn counters(&self) -> ReaderCounters {
        self.counters.clone()
    }

    pub fn bytes_read(&self) -> u64 {
        self.counters.bytes_read()
    }

    pub fn into_inner(self) -> R {
        self.inner
    }
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.counters.read_calls.fetch_add(1, Ordering::Relaxed);
        let limit = self
            .max_read_chunk
            .map_or(buf.len(), |cap| buf.len().min(cap));
        let n = self.inner.read(&mut buf[..limit])?;
        self.counters
            .bytes_read
            .fetch_add(n as u64, Ordering::Relaxed);
        self.counters
            .last_position
            .fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

impl<R: Seek> Seek for CountingReader<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.counters.seek_calls.fetch_add(1, Ordering::Relaxed);
        let next = self.inner.seek(pos)?;
        self.counters.last_position.store(next, Ordering::Relaxed);
        Ok(next)
    }
}

/// Shared lock-free byte budget tracker attached to a [`BudgetedSource`].
#[derive(Debug)]
pub(crate) struct IoBudget {
    total_bytes_read: AtomicU64,
    phase_bytes_read: AtomicU64,
    phase_limit: AtomicU64,
    budget_exceeded: AtomicBool,
}

impl IoBudget {
    pub(crate) fn new(initial_limit: u64) -> Self {
        Self {
            total_bytes_read: AtomicU64::new(0),
            phase_bytes_read: AtomicU64::new(0),
            phase_limit: AtomicU64::new(initial_limit),
            budget_exceeded: AtomicBool::new(false),
        }
    }

    pub(crate) fn reset_phase(&self, limit: u64) {
        self.phase_bytes_read.store(0, Ordering::Relaxed);
        self.phase_limit.store(limit, Ordering::Relaxed);
        self.budget_exceeded.store(false, Ordering::Relaxed);
    }

    pub(crate) fn total_bytes_read(&self) -> u64 {
        self.total_bytes_read.load(Ordering::Relaxed)
    }

    pub(crate) fn exceeded_limit(&self) -> Option<u64> {
        if self.budget_exceeded.load(Ordering::Relaxed) {
            Some(self.phase_limit.load(Ordering::Relaxed))
        } else {
            None
        }
    }

    fn remaining_budget(&self) -> Result<u64, io::Error> {
        let used = self.phase_bytes_read.load(Ordering::Relaxed);
        let limit = self.phase_limit.load(Ordering::Relaxed);
        if used >= limit {
            self.budget_exceeded.store(true, Ordering::Relaxed);
            return Err(io::Error::other("mediafacet read budget exceeded"));
        }
        Ok(limit - used)
    }

    fn record_read(&self, n: usize) {
        let delta = n as u64;
        self.phase_bytes_read.fetch_add(delta, Ordering::Relaxed);
        self.total_bytes_read.fetch_add(delta, Ordering::Relaxed);
    }
}

/// Internal Symphonia `MediaSource` adapter enforcing byte budgets and logical base offsets.
pub(crate) struct BudgetedSource<R: Seek> {
    inner: R,
    base_offset: u64,
    logical_len: u64,
    logical_pos: u64,
    budget: Arc<IoBudget>,
    restore_pos: u64,
    restore_on_drop: Arc<AtomicBool>,
}

impl<R: Seek> BudgetedSource<R> {
    pub(crate) fn new(
        inner: R,
        base_offset: u64,
        stream_len: u64,
        budget: Arc<IoBudget>,
        restore_pos: u64,
        restore_on_drop: Arc<AtomicBool>,
    ) -> Result<Self, DecodeError> {
        let logical_len = stream_len
            .checked_sub(base_offset)
            .ok_or(DecodeError::Truncated)?;
        Ok(Self {
            inner,
            base_offset,
            logical_len,
            logical_pos: 0,
            budget,
            restore_pos,
            restore_on_drop,
        })
    }
}

impl<R: Seek> Drop for BudgetedSource<R> {
    fn drop(&mut self) {
        if self.restore_on_drop.load(Ordering::Relaxed) {
            let _ = self.inner.seek(SeekFrom::Start(self.restore_pos));
        }
    }
}

impl<R: Read + Seek> Read for BudgetedSource<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.logical_pos >= self.logical_len {
            return Ok(0);
        }
        let remaining_budget = self.budget.remaining_budget()?;
        let remaining_stream = self.logical_len - self.logical_pos;
        let allowed = remaining_budget.min(remaining_stream);
        let to_read = usize::try_from(allowed)
            .unwrap_or(usize::MAX)
            .min(buf.len());
        let n = self.inner.read(&mut buf[..to_read])?;
        self.logical_pos = self.logical_pos.saturating_add(n as u64);
        self.budget.record_read(n);
        Ok(n)
    }
}

impl<R: Seek> Seek for BudgetedSource<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let target: i128 = match pos {
            SeekFrom::Start(offset) => i128::from(offset),
            SeekFrom::Current(delta) => i128::from(self.logical_pos) + i128::from(delta),
            SeekFrom::End(delta) => i128::from(self.logical_len) + i128::from(delta),
        };
        if target < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot seek before logical stream start",
            ));
        }
        let logical = u64::try_from(target)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "seek position overflow"))?;
        let physical = self.base_offset.checked_add(logical).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "physical seek offset overflow")
        })?;
        let reached = self.inner.seek(SeekFrom::Start(physical))?;
        self.logical_pos = reached.saturating_sub(self.base_offset);
        Ok(self.logical_pos)
    }
}

impl<R: Read + Seek + Send + Sync> MediaSource for BudgetedSource<R> {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.logical_len)
    }
}

/// Result of bounded leading header & container pre-inspection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PreparedStream {
    pub(crate) stream_len: u64,
    pub(crate) audio_start: u64,
    pub(crate) wav_data_bytes: Option<u64>,
}

/// Result of parsing a leading ID3v2 header prefix.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Id3v2Header {
    Absent,
    Present {
        total_span: u64,
        payload_and_footer: u64,
    },
}

// Adapted from Sonic853/TTPlayer 672790f47ef6803ca4298307530e37f1ca2ca88c,
// src/audio/format_probe.cpp:19-23 and 108-112 (Id3Header and bounded ID3v2 offset).
// Copyright (c) 2026 Sonic853. MIT, see LICENSES/TTPlayer-MIT.txt.
pub(crate) fn parse_id3v2_header(bytes: &[u8]) -> Result<Id3v2Header, DecodeError> {
    if bytes.len() < 3 || &bytes[..3] != b"ID3" {
        return Ok(Id3v2Header::Absent);
    }
    if bytes.len() < 10 {
        return Err(DecodeError::Truncated);
    }
    let version = bytes[3];
    let revision = bytes[4];
    let flags = bytes[5];
    let synchsafe_invalid = ((bytes[6] | bytes[7] | bytes[8] | bytes[9]) & 0x80) != 0;
    if !(2..=4).contains(&version) || revision == 0xff || synchsafe_invalid {
        return Err(DecodeError::InvalidData);
    }
    let synchsafe = (u64::from(bytes[6]) << 21)
        | (u64::from(bytes[7]) << 14)
        | (u64::from(bytes[8]) << 7)
        | u64::from(bytes[9]);
    let footer = if version == 4 && (flags & 0x10) != 0 {
        10
    } else {
        0
    };
    let payload_and_footer = synchsafe + footer;
    let total_span = 10 + payload_and_footer;
    Ok(Id3v2Header::Present {
        total_span,
        payload_and_footer,
    })
}

pub(crate) fn map_io_error(err: &io::Error, budget: &IoBudget) -> DecodeError {
    if let Some(limit) = budget.exceeded_limit() {
        return DecodeError::BudgetExceeded { limit };
    }
    match err.kind() {
        io::ErrorKind::UnexpectedEof => DecodeError::Truncated,
        io::ErrorKind::Unsupported => DecodeError::Unseekable,
        kind => DecodeError::Io(kind),
    }
}

pub(crate) fn save_position<R: Seek>(reader: &mut R) -> Result<u64, DecodeError> {
    reader.stream_position().map_err(|err| match err.kind() {
        io::ErrorKind::Unsupported | io::ErrorKind::NotSeekable => DecodeError::Unseekable,
        kind => DecodeError::Io(kind),
    })
}

fn read_exact_budgeted<R: Read>(
    reader: &mut R,
    buf: &mut [u8],
    budget: &IoBudget,
) -> Result<usize, DecodeError> {
    let mut filled = 0;
    while filled < buf.len() {
        let rem_budget = budget
            .remaining_budget()
            .map_err(|err| map_io_error(&err, budget))?;
        let chunk = usize::try_from(rem_budget)
            .unwrap_or(usize::MAX)
            .min(buf.len() - filled);
        let n = reader
            .read(&mut buf[filled..filled + chunk])
            .map_err(|err| map_io_error(&err, budget))?;
        if n == 0 {
            break;
        }
        budget.record_read(n);
        filled += n;
    }
    Ok(filled)
}

fn seek_abs<R: Seek>(reader: &mut R, offset: u64, budget: &IoBudget) -> Result<u64, DecodeError> {
    reader
        .seek(SeekFrom::Start(offset))
        .map_err(|err| map_io_error(&err, budget))
}

/// Inspect leading container structure and metadata sizes within the configured probe budget.
///
/// Leaves `reader` positioned at `audio_start` on success; callers are responsible for restoring
/// the original caller cursor on probe completion or failure.
pub(crate) fn inspect_and_prepare<R: Read + Seek>(
    reader: &mut R,
    limits: DecodeLimits,
    budget: &IoBudget,
) -> Result<PreparedStream, DecodeError> {
    let stream_len = reader
        .seek(SeekFrom::End(0))
        .map_err(|err| match err.kind() {
            io::ErrorKind::Unsupported | io::ErrorKind::NotSeekable => DecodeError::Unseekable,
            _ => map_io_error(&err, budget),
        })?;
    if stream_len == 0 {
        return Err(DecodeError::EmptySource);
    }

    seek_abs(reader, 0, budget)?;
    let mut head = [0u8; 12];
    let first_len = usize::try_from(stream_len.min(12)).unwrap_or(12);
    let got = read_exact_budgeted(reader, &mut head[..first_len], budget)?;

    let audio_start = match parse_id3v2_header(&head[..got])? {
        Id3v2Header::Absent => 0,
        Id3v2Header::Present {
            total_span,
            payload_and_footer,
        } => {
            if payload_and_footer > limits.max_metadata_bytes || total_span > HARD_ID3_SKIP_LIMIT {
                return Err(DecodeError::MetadataTooLarge {
                    size: payload_and_footer,
                    limit: limits.max_metadata_bytes,
                });
            }
            if total_span >= stream_len {
                return Err(DecodeError::Truncated);
            }
            total_span
        }
    };

    let (container_head, container_head_len) = if audio_start == 0 {
        (head, got)
    } else {
        seek_abs(reader, audio_start, budget)?;
        let mut after_id3 = [0u8; 12];
        let want = usize::try_from((stream_len - audio_start).min(12)).unwrap_or(12);
        let read_n = read_exact_budgeted(reader, &mut after_id3[..want], budget)?;
        (after_id3, read_n)
    };
    let prefix = &container_head[..container_head_len];

    // Fast-fail known unsupported container magic so probe never scans into non-audio payloads.
    if prefix.starts_with(b"OggS")
        || prefix.starts_with(&[0x1a, 0x45, 0xdf, 0xa3])
        || prefix.starts_with(b"\x89PNG")
        || prefix.starts_with(b"FORM")
        || prefix.starts_with(b"caff")
    {
        return Err(DecodeError::UnsupportedContainer);
    }

    let mut wav_data_bytes = None;
    if prefix.starts_with(b"RIFF") {
        wav_data_bytes = Some(inspect_riff(
            reader,
            prefix,
            audio_start,
            stream_len,
            limits,
            budget,
        )?);
    } else if prefix.starts_with(b"fLaC") {
        inspect_flac(reader, audio_start, stream_len, limits, budget)?;
    } else if prefix.len() >= 8 && &prefix[4..8] == b"ftyp" {
        inspect_isomp4(reader, audio_start, stream_len, limits, budget)?;
    }

    seek_abs(reader, audio_start, budget)?;
    Ok(PreparedStream {
        stream_len,
        audio_start,
        wav_data_bytes,
    })
}

fn inspect_riff<R: Read + Seek>(
    reader: &mut R,
    prefix: &[u8],
    audio_start: u64,
    stream_len: u64,
    limits: DecodeLimits,
    budget: &IoBudget,
) -> Result<u64, DecodeError> {
    if prefix.len() < 12 {
        return Err(DecodeError::Truncated);
    }
    let riff_size = u64::from(u32::from_le_bytes([
        prefix[4], prefix[5], prefix[6], prefix[7],
    ]));
    if riff_size < 4 {
        return Err(DecodeError::InvalidData);
    }
    let riff_end = audio_start
        .checked_add(8)
        .and_then(|v| v.checked_add(riff_size))
        .ok_or(DecodeError::InvalidData)?;
    if riff_end > stream_len {
        return Err(DecodeError::Truncated);
    }
    match &prefix[8..12] {
        b"AVI " => return Err(DecodeError::NoSupportedTrack),
        b"WAVE" => {}
        _ => return Err(DecodeError::UnsupportedContainer),
    }

    let mut pos = audio_start + 12;
    let mut has_fmt = false;
    let mut data_size: Option<u64> = None;
    let mut metadata_total: u64 = 0;

    for _ in 0..512 {
        if pos >= riff_end {
            break;
        }
        if pos + 8 > riff_end {
            return Err(DecodeError::Truncated);
        }
        seek_abs(reader, pos, budget)?;
        let mut hdr = [0u8; 8];
        if read_exact_budgeted(reader, &mut hdr, budget)? < 8 {
            return Err(DecodeError::Truncated);
        }
        let chunk_id = &hdr[0..4];
        let chunk_len = u64::from(u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]));
        let chunk_end = pos
            .checked_add(8)
            .and_then(|v| v.checked_add(chunk_len))
            .ok_or(DecodeError::InvalidData)?;
        if chunk_end > riff_end {
            return Err(DecodeError::Truncated);
        }
        match chunk_id {
            b"fmt " => {
                if chunk_len < 16 {
                    return Err(DecodeError::InvalidData);
                }
                has_fmt = true;
            }
            b"data" => {
                data_size = Some(chunk_len);
            }
            b"LIST" | b"id3 " | b"ID3 " => {
                metadata_total = metadata_total.saturating_add(chunk_len);
                if metadata_total > limits.max_metadata_bytes {
                    return Err(DecodeError::MetadataTooLarge {
                        size: metadata_total,
                        limit: limits.max_metadata_bytes,
                    });
                }
            }
            _ => {}
        }
        let padded = chunk_len + (chunk_len & 1);
        pos = pos
            .checked_add(8)
            .and_then(|v| v.checked_add(padded))
            .ok_or(DecodeError::InvalidData)?;
    }

    if !has_fmt {
        return Err(DecodeError::InvalidData);
    }
    match data_size {
        Some(bytes) if bytes > 0 => Ok(bytes),
        _ => Err(DecodeError::Truncated),
    }
}

fn inspect_flac<R: Read + Seek>(
    reader: &mut R,
    audio_start: u64,
    stream_len: u64,
    limits: DecodeLimits,
    budget: &IoBudget,
) -> Result<(), DecodeError> {
    let mut pos = audio_start + 4;
    let mut has_stream_info = false;
    let mut metadata_total: u64 = 0;
    let mut saw_last = false;

    for _ in 0..256 {
        if pos + 4 > stream_len {
            return Err(DecodeError::Truncated);
        }
        seek_abs(reader, pos, budget)?;
        let mut hdr = [0u8; 4];
        if read_exact_budgeted(reader, &mut hdr, budget)? < 4 {
            return Err(DecodeError::Truncated);
        }
        let is_last = (hdr[0] & 0x80) != 0;
        let block_type = hdr[0] & 0x7f;
        if block_type == 127 {
            return Err(DecodeError::InvalidData);
        }
        let block_len = (u64::from(hdr[1]) << 16) | (u64::from(hdr[2]) << 8) | u64::from(hdr[3]);
        let next_pos = pos
            .checked_add(4)
            .and_then(|v| v.checked_add(block_len))
            .ok_or(DecodeError::InvalidData)?;
        if next_pos > stream_len {
            return Err(DecodeError::Truncated);
        }
        if block_type == 0 {
            if block_len != 34 {
                return Err(DecodeError::InvalidData);
            }
            has_stream_info = true;
        } else {
            metadata_total = metadata_total.saturating_add(block_len);
            if metadata_total > limits.max_metadata_bytes {
                return Err(DecodeError::MetadataTooLarge {
                    size: metadata_total,
                    limit: limits.max_metadata_bytes,
                });
            }
        }
        pos = next_pos;
        if is_last {
            saw_last = true;
            break;
        }
    }

    if !saw_last || !has_stream_info {
        return Err(DecodeError::InvalidData);
    }
    if pos >= stream_len {
        return Err(DecodeError::Truncated);
    }
    Ok(())
}

struct Mp4BoxHeader {
    fourcc: [u8; 4],
    payload_start: u64,
    end: u64,
}

fn read_mp4_box_header<R: Read + Seek>(
    reader: &mut R,
    pos: u64,
    parent_end: u64,
    budget: &IoBudget,
) -> Result<Mp4BoxHeader, DecodeError> {
    if pos + 8 > parent_end {
        return Err(DecodeError::Truncated);
    }
    seek_abs(reader, pos, budget)?;
    let mut hdr = [0u8; 8];
    if read_exact_budgeted(reader, &mut hdr, budget)? < 8 {
        return Err(DecodeError::Truncated);
    }
    let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let fourcc = [hdr[4], hdr[5], hdr[6], hdr[7]];
    let (header_len, total_size) = match size32 {
        0 => (8u64, parent_end - pos),
        1 => {
            if pos + 16 > parent_end {
                return Err(DecodeError::Truncated);
            }
            let mut ext = [0u8; 8];
            if read_exact_budgeted(reader, &mut ext, budget)? < 8 {
                return Err(DecodeError::Truncated);
            }
            let size64 = u64::from_be_bytes(ext);
            if size64 < 16 {
                return Err(DecodeError::InvalidData);
            }
            (16u64, size64)
        }
        n if n < 8 => return Err(DecodeError::InvalidData),
        n => (8u64, u64::from(n)),
    };
    let end = pos
        .checked_add(total_size)
        .ok_or(DecodeError::InvalidData)?;
    if end > parent_end {
        return Err(DecodeError::Truncated);
    }
    Ok(Mp4BoxHeader {
        fourcc,
        payload_start: pos + header_len,
        end,
    })
}

#[derive(Default)]
struct Mp4TrackFlags {
    saw_video: bool,
    saw_audio: bool,
}

fn inspect_mp4_children<R: Read + Seek>(
    reader: &mut R,
    mut pos: u64,
    parent_end: u64,
    depth: u8,
    limits: DecodeLimits,
    budget: &IoBudget,
    flags: &mut Mp4TrackFlags,
) -> Result<(), DecodeError> {
    if depth > 4 {
        return Ok(());
    }
    for _ in 0..256 {
        if pos >= parent_end {
            break;
        }
        let bx = read_mp4_box_header(reader, pos, parent_end, budget)?;
        let payload_len = bx.end - bx.payload_start;
        match &bx.fourcc {
            b"meta" | b"udta" => {
                if payload_len > limits.max_metadata_bytes {
                    return Err(DecodeError::MetadataTooLarge {
                        size: payload_len,
                        limit: limits.max_metadata_bytes,
                    });
                }
            }
            b"trak" | b"mdia" => {
                inspect_mp4_children(
                    reader,
                    bx.payload_start,
                    bx.end,
                    depth + 1,
                    limits,
                    budget,
                    flags,
                )?;
            }
            b"hdlr" if payload_len >= 12 => {
                seek_abs(reader, bx.payload_start, budget)?;
                let mut hdlr = [0u8; 12];
                if read_exact_budgeted(reader, &mut hdlr, budget)? < 12 {
                    return Err(DecodeError::Truncated);
                }
                match &hdlr[8..12] {
                    b"vide" => flags.saw_video = true,
                    b"soun" => flags.saw_audio = true,
                    _ => {}
                }
            }
            _ => {}
        }
        pos = bx.end;
    }
    Ok(())
}

fn inspect_isomp4<R: Read + Seek>(
    reader: &mut R,
    audio_start: u64,
    stream_len: u64,
    limits: DecodeLimits,
    budget: &IoBudget,
) -> Result<(), DecodeError> {
    let mut pos = audio_start;
    let mut has_moov = false;
    let mut has_mdat = false;
    let mut flags = Mp4TrackFlags::default();

    for _ in 0..256 {
        if pos >= stream_len {
            break;
        }
        let bx = read_mp4_box_header(reader, pos, stream_len, budget)?;
        let payload_len = bx.end - bx.payload_start;
        match &bx.fourcc {
            b"meta" | b"udta" => {
                if payload_len > limits.max_metadata_bytes {
                    return Err(DecodeError::MetadataTooLarge {
                        size: payload_len,
                        limit: limits.max_metadata_bytes,
                    });
                }
            }
            b"moov" => {
                has_moov = true;
                inspect_mp4_children(
                    reader,
                    bx.payload_start,
                    bx.end,
                    1,
                    limits,
                    budget,
                    &mut flags,
                )?;
            }
            b"mdat" => {
                has_mdat = true;
            }
            _ => {}
        }
        pos = bx.end;
    }

    if flags.saw_video {
        return Err(DecodeError::NoSupportedTrack);
    }
    if !has_moov || !has_mdat {
        return Err(DecodeError::Truncated);
    }
    if !flags.saw_audio {
        return Err(DecodeError::NoSupportedTrack);
    }
    #[cfg(not(feature = "aac"))]
    {
        Err(DecodeError::UnsupportedContainer)
    }
    #[cfg(feature = "aac")]
    Ok(())
}
