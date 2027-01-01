//! MediaFacet C ABI v1. All control calls for a handle are serialized by the host.
//! Render access uses a separate, exclusively leased token. See include/mediafacet.h.
#![forbid(unsafe_op_in_unsafe_fn)]

mod render;
mod types;
use mediafacet_core::{
    clock::Confidence,
    segment::{Segment, SegmentId, TrackId},
    time::{FrameCount, MediaTime, Rounding, TimeBase},
};
use mediafacet_engine::{
    EngineError, PlaybackState, RequestId, Session, SessionLimits, transport::OutputFormat,
};
pub use render::*;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
    sync::atomic::{AtomicBool, Ordering},
};
pub use types::*;

type Check<T = ()> = Result<T, i32>;

/// Opaque to C. Stable address from creation through final destruction.
pub struct MediaFacetSession {
    engine: Session,
    token: MediaFacetRenderToken,
    // A panicked worker has already been joined. Session cannot transition to
    // Closed in that case, but the control owner must still be able to free it.
    failed_join: AtomicBool,
}

fn control(f: impl FnOnce() -> Check) -> i32 {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(payload) => {
            // Even the panic payload's destructor may panic. Only quarantine
            // a second payload on this exceptional, non-RT path.
            if let Err(second) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                std::mem::forget(second);
            }
            ERR_INTERNAL
        }
    }
}

// These checks only reject impossible spans. The host guarantees allocation,
// lifetime, initialization, permissions and disjointness for accessible spans.
fn span<T>(p: *const T, len: u64) -> Check<usize> {
    let n = usize::try_from(len).map_err(|_| ERR_OVERFLOW)?;
    let bytes = n
        .checked_mul(size_of::<T>())
        .filter(|&b| b <= isize::MAX as usize)
        .ok_or(ERR_OVERFLOW)?;
    if p.is_null() {
        return Err(ERR_NULL);
    }
    if !p.is_aligned() {
        return Err(ERR_INVALID);
    }
    p.addr().checked_add(bytes).ok_or(ERR_OVERFLOW)?;
    Ok(n)
}

// Only our six repr(C) records have this prefix. No reference to an entire
// record may be constructed before the host has advertised a sufficient size.
trait Record: Copy {}
impl Record for MediaFacetTime {}
impl Record for MediaFacetConfig {}
impl Record for MediaFacetSnapshot {}
impl Record for MediaFacetEvent {}
impl Record for MediaFacetStats {}
impl Record for MediaFacetReport {}

unsafe fn record<T: Record>(p: *const T) -> Check {
    span(p, 1)?;
    let words = p.cast::<u32>();
    // SAFETY: caller supplies an aligned readable two-word prefix even for
    // truncated records. Both fields are u32 with all bit patterns valid.
    let (size, version) = unsafe { (words.read(), words.add(1).read()) };
    if version != ABI_VERSION {
        return Err(ERR_VERSION);
    }
    if (size as usize) < size_of::<T>() {
        return Err(ERR_BUFFER);
    }
    Ok(())
}

unsafe fn input<T: Record>(p: *const T) -> Check<T> {
    // SAFETY: the host supplies an initialized input prefix and the advertised
    // storage. Copy the known part only after checking its size and version.
    unsafe {
        record(p)?;
        Ok(p.read())
    }
}

unsafe fn output<T: Record>(p: *mut T, make: impl FnOnce() -> Check<T>) -> Check {
    // SAFETY: host lends the initialized header and disjoint writable storage.
    unsafe {
        record(p)?;
    }
    let value = make()?;
    // SAFETY: the verified v1 prefix fits, T is Copy, and the caller keeps
    // the destination live until return. No read of output payload or tail.
    unsafe {
        p.write(value);
    }
    Ok(())
}

unsafe fn handle<'a>(p: *const MediaFacetSession) -> Check<&'a MediaFacetSession> {
    span(p, 1)?;
    // SAFETY: caller holds the unique control role on a live Box until return.
    // The renderer only accesses the embedded synchronized token by shared ref.
    Ok(unsafe { &*p })
}

unsafe fn command(
    p: *const MediaFacetSession,
    id: *mut u64,
    run: impl FnOnce(&MediaFacetSession) -> Check<RequestId>,
) -> i32 {
    control(|| {
        span(id, 1)?;
        // SAFETY: forwarded from the exported control call for this invocation.
        let s = unsafe { handle(p)? };
        let request = run(s)?;
        // SAFETY: the host reserved an exclusive aligned request slot.
        unsafe { id.write(request.get()) };
        Ok(())
    })
}

impl MediaFacetTime {
    fn base(&self) -> Check<TimeBase> {
        TimeBase::new(self.numerator, self.denominator).map_err(timeline)
    }
    fn position(&self) -> Check<MediaTime> {
        MediaTime::new(self.ticks, self.base()?).map_err(timeline)
    }
}

fn ready(s: &MediaFacetSession) -> Check<&Session> {
    if s.failed_join.load(Ordering::Relaxed) {
        return Err(ERR_INTERNAL);
    }
    if s.token.stopping() {
        return Err(ERR_STOPPING);
    }
    Ok(&s.engine)
}

fn finish(s: &MediaFacetSession, close: bool) -> Check<RequestId> {
    if s.token.busy() {
        return Err(ERR_BUSY);
    }
    let request = if close {
        s.engine.close()
    } else {
        s.engine.stop()
    }
    .map_err(|e| {
        if matches!(e, EngineError::WorkerPanicked) {
            s.failed_join.store(true, Ordering::Relaxed);
        }
        code(e)
    })?;
    s.token.reset_stop();
    Ok(request)
}

fn present(
    s: &MediaFacetSession,
    r: MediaFacetReport,
    time: MediaFacetTime,
    confidence: u32,
) -> Check {
    if r.session_id != s.token.id() {
        return Err(ERR_SESSION);
    }
    let snap = s.engine.snapshot();
    if snap.state == PlaybackState::Closed {
        return Err(ERR_CLOSED);
    }
    if r.generation != snap.generation.get() {
        return Err(ERR_STALE);
    }
    let confidence = match confidence {
        CONFIDENCE_EXACT => Confidence::Exact,
        CONFIDENCE_ESTIMATED => Confidence::Estimated,
        _ => return Err(ERR_INVALID),
    };
    let clock = snap.clock.ok_or(ERR_STATE)?;
    let rate = snap.format.ok_or(ERR_STATE)?.sample_rate;
    let first = clock
        .anchor
        .to_frames(rate, Rounding::Ceil)
        .map_err(timeline)?;
    let frames =
        FrameCount::new(i64::try_from(r.submitted).map_err(|_| ERR_OVERFLOW)?).map_err(timeline)?;
    let ceiling = first
        .checked_add(frames)
        .and_then(|f| f.at_rate(rate))
        .map_err(timeline)?;
    let base = time.base()?;
    if r.media_frames == 0
        || u64::from(r.media_frames) > r.submitted
        || ceiling > clock.submitted
        // Only the last report can rely on ADR 0002's upper duration clamp.
        || (clock.key.track.duration != Some(ceiling)
            && MediaTime::new(time.ticks.max(0), base).map_err(timeline)? > ceiling)
    {
        return Err(ERR_ORDER);
    }
    s.engine
        .report_presented(clock.key, time.ticks, base, confidence)
        .map_err(code)
}

/// Get the ABI revision.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub extern "C" fn mediafacet_abi_version() -> u32 {
    ABI_VERSION
}

/// Query the capability mask of this build.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub extern "C" fn mediafacet_capabilities() -> u64 {
    use mediafacet_decode::{CapabilityAvailability, CodecKind, ContainerFormat, query_capability};
    let mut mask =
        CAP_HEADLESS | CAP_RENDER | CAP_SEGMENTS | CAP_VOLUME | CAP_WAV | CAP_FLAC | CAP_MP3;
    if query_capability(ContainerFormat::IsoMp4, CodecKind::AacLc)
        == CapabilityAvailability::Available
    {
        mask |= CAP_AAC;
    }
    mask
}

/// Copy UTF-8 including NUL. Query needed bytes with NULL and zero.
///
/// # Safety
/// needed is writable. A nonempty dst is disjoint and writable for capacity bytes.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_error_text(
    status: i32,
    dst: *mut u8,
    capacity: u64,
    needed: *mut u64,
) -> i32 {
    control(|| {
        span(needed, 1)?;
        let b = message(status).as_bytes();
        let required = b.len() + 1;
        if capacity != 0 {
            span(dst, capacity)?;
        }
        // SAFETY: checked output slot and independent writable byte range.
        unsafe {
            needed.write(required as u64);
        }
        if capacity == 0 && dst.is_null() {
            return Ok(());
        }
        if capacity < required as u64 {
            return Err(ERR_BUFFER);
        }
        // SAFETY: the exclusive buffer fits the static message and trailing NUL.
        // Host storage cannot alias this immutable static text.
        unsafe {
            ptr::copy_nonoverlapping(b.as_ptr(), dst, b.len());
            dst.add(b.len()).write(0);
        }
        Ok(())
    })
}

fn defaults() -> MediaFacetConfig {
    let l = SessionLimits::default();
    MediaFacetConfig {
        sample_rate: 48000,
        channels: 2,
        max_callback_frames: 1024,
        target_buffer_ms: l.target_buffer_ms,
        max_buffer_ms: l.max_buffer_ms,
        max_buffer_bytes: l.max_buffer_bytes as u32,
        max_events: l.max_event_queue as u32,
        ..MediaFacetConfig::default()
    }
}

unsafe fn with_path<T>(
    path: *const u8,
    len: u64,
    use_path: impl FnOnce(&str) -> Check<T>,
) -> Check<T> {
    if len == 0 {
        return Err(ERR_INVALID);
    }
    let len = span(path, len)?;
    if len > 65536 {
        return Err(ERR_INVALID);
    }
    // SAFETY: caller guarantees one readable, initialized range through
    // return. The bounded borrow cannot escape the closure.
    let bytes = unsafe { std::slice::from_raw_parts(path, len) };
    if bytes.contains(&0) {
        return Err(ERR_INVALID);
    }
    use_path(std::str::from_utf8(bytes).map_err(|_| ERR_UTF8)?)
}

/// Probe a local file synchronously and return defaults matching the selected track.
///
/// # Safety
/// path is readable for len bytes. config is a disjoint writable record with initialized header.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_probe_config(
    path: *const u8,
    len: u64,
    config: *mut MediaFacetConfig,
) -> i32 {
    control(|| {
        // SAFETY: input lives through the probe and the checked output is exclusive.
        unsafe {
            output(config, || {
                with_path(path, len, |name| {
                    let mut file = std::fs::File::open(name).map_err(|_| ERR_IO)?;
                    let summary = mediafacet_decode::probe_reader(&mut file, &Default::default())
                        .map_err(|err| code(EngineError::Decode(err)))?;
                    Ok(MediaFacetConfig {
                        sample_rate: summary.format.sample_rate,
                        channels: summary.format.channels.into(),
                        ..defaults()
                    })
                })
            })
        }
    })
}

/// Fill v1 defaults after checking the caller header.
///
/// # Safety
/// config is a writable record with initialized size and version.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_default_config(config: *mut MediaFacetConfig) -> i32 {
    control(|| {
        // SAFETY: caller lends the initialized header and exclusive output.
        unsafe { output(config, || Ok(defaults())) }
    })
}

/// Create a session with an immutable output configuration.
///
/// # Safety
/// config is initialized. slot is a separate exclusive pointer initialized to NULL.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_create(
    config: *const MediaFacetConfig,
    slot: *mut *mut MediaFacetSession,
) -> i32 {
    control(|| {
        span(slot, 1)?;
        // SAFETY: caller initializes the slot and provides a complete advertised config.
        let cfg = unsafe {
            if !slot.read().is_null() {
                return Err(ERR_BUSY);
            }
            input(config)?
        };
        if cfg.reserved != 0 || cfg.max_events < 6 {
            return Err(ERR_INVALID);
        }
        let limits = SessionLimits {
            target_buffer_ms: cfg.target_buffer_ms,
            max_buffer_ms: cfg.max_buffer_ms,
            max_buffer_bytes: cfg.max_buffer_bytes as usize,
            max_event_queue: cfg.max_events as usize,
            ..SessionLimits::default()
        };
        let format = OutputFormat {
            sample_rate: cfg.sample_rate,
            channels: u8::try_from(cfg.channels).map_err(|_| ERR_INVALID)?,
            max_callback_frames: cfg.max_callback_frames as usize,
        };
        let (engine, renderer) = Session::with_realtime(limits, format).map_err(code)?;
        let token = MediaFacetRenderToken::new(
            engine.snapshot().session_id.get(),
            format.channels,
            renderer,
        );
        let owner = Box::new(MediaFacetSession {
            engine,
            token,
            failed_join: AtomicBool::new(false),
        });
        // SAFETY: the host takes exactly one live owner in the checked empty slot.
        unsafe {
            slot.write(Box::into_raw(owner));
        }
        Ok(())
    })
}

/// Free after close or a failed worker join. No lease may remain. NULL is a no-op.
///
/// # Safety
/// slot uniquely owns a live create result or NULL. No call may race destruction. After success all aliases are invalid.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_destroy(slot: *mut *mut MediaFacetSession) -> i32 {
    control(|| {
        span(slot, 1)?;
        // SAFETY: caller exclusively owns the initialized pointer slot.
        let p = unsafe { slot.read() };
        if p.is_null() {
            return Ok(());
        }
        // SAFETY: only the original live handle may be supplied. No other control
        // call, release or destruction can race inspection.
        let s = unsafe { handle(p)? };
        if s.token.busy() {
            return Err(ERR_BUSY);
        }
        if !s.failed_join.load(Ordering::Relaxed)
            && s.engine.snapshot().state != PlaybackState::Closed
        {
            return Err(ERR_STATE);
        }
        // SAFETY: no callbacks or aliases in use, and Box::into_raw in create is
        // paired exactly once. Clear the host slot before running destructors.
        unsafe {
            slot.write(ptr::null_mut());
            drop(Box::from_raw(p));
        }
        Ok(())
    })
}

/// Copy a UTF-8 path without NUL. Success accepts an asynchronous open.
///
/// # Safety
/// Live serialized control handle and separate writable request ID. path is readable for len bytes until return.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_open(
    s: *const MediaFacetSession,
    path: *const u8,
    len: u64,
    id: *mut u64,
) -> i32 {
    // SAFETY: the host owns control for the call, id is exclusive, and any
    // input bytes or records remain initialized and disjoint until return.
    unsafe {
        command(s, id, |s| {
            with_path(path, len, |path| ready(s)?.open_path(path).map_err(code))
        })
    }
}

/// Select a supported track from the current source.
///
/// # Safety
/// Live serialized control handle and separate writable request ID.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_select_track(
    s: *const MediaFacetSession,
    track_id: u64,
    id: *mut u64,
) -> i32 {
    // SAFETY: the host owns control for the call, id is exclusive, and any
    // input bytes or records remain initialized and disjoint until return.
    unsafe {
        command(s, id, |s| {
            ready(s)?
                .select_track(TrackId::new(track_id).map_err(timeline)?)
                .map_err(code)
        })
    }
}

/// Start or resume playback.
///
/// # Safety
/// Live serialized control handle and separate writable request ID.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_play(s: *const MediaFacetSession, id: *mut u64) -> i32 {
    // SAFETY: the host owns control for the call, id is exclusive, and any
    // input bytes or records remain initialized and disjoint until return.
    unsafe { command(s, id, |s| ready(s)?.play().map_err(code)) }
}

/// Pause without dropping queued media.
///
/// # Safety
/// Live serialized control handle and separate writable request ID.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_pause(s: *const MediaFacetSession, id: *mut u64) -> i32 {
    // SAFETY: the host owns control for the call, id is exclusive, and any
    // input bytes or records remain initialized and disjoint until return.
    unsafe { command(s, id, |s| ready(s)?.pause().map_err(code)) }
}

/// Request an absolute seek in source time.
///
/// # Safety
/// Live serialized control handle and separate writable request ID. target is an initialized time record.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_seek(
    s: *const MediaFacetSession,
    target: *const MediaFacetTime,
    id: *mut u64,
) -> i32 {
    // SAFETY: the host owns control for the call, id is exclusive, and any
    // input bytes or records remain initialized and disjoint until return.
    unsafe {
        command(s, id, |s| {
            let target = input(target)?.position()?;
            ready(s)?.seek(target).map_err(code)
        })
    }
}

/// Set a nonempty half-open interval on the active track.
///
/// # Safety
/// Live serialized control handle and separate writable request ID. Both times are initialized input records.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_set_segment(
    s: *const MediaFacetSession,
    segment_id: u64,
    start: *const MediaFacetTime,
    end: *const MediaFacetTime,
    id: *mut u64,
) -> i32 {
    // SAFETY: the host owns control for the call, id is exclusive, and any
    // input bytes or records remain initialized and disjoint until return.
    unsafe {
        command(s, id, |s| {
            let start = input(start)?.position()?;
            let end = input(end)?.position()?;
            let engine = ready(s)?;
            let snap = engine.snapshot();
            if snap.state == PlaybackState::Closed {
                return Err(ERR_CLOSED);
            }
            let track = snap.selected_track.ok_or(ERR_STATE)?.track;
            let segment = Segment::new(
                SegmentId::new(segment_id).map_err(timeline)?,
                track,
                start,
                end,
            )
            .map_err(timeline)?;
            engine.set_segment(Some(segment)).map_err(code)
        })
    }
}

/// Clear the interval and seek to the current position.
///
/// # Safety
/// Live serialized control handle and separate writable request ID.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_clear_segment(
    s: *const MediaFacetSession,
    id: *mut u64,
) -> i32 {
    // SAFETY: the host owns control for the call, id is exclusive, and any
    // input bytes or records remain initialized and disjoint until return.
    unsafe { command(s, id, |s| ready(s)?.set_segment(None).map_err(code)) }
}

/// Set finite application gain from zero through one inclusive.
///
/// # Safety
/// Live serialized control handle and separate writable request ID.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_set_volume(
    s: *const MediaFacetSession,
    gain: f32,
    id: *mut u64,
) -> i32 {
    // SAFETY: the host owns control for the call, id is exclusive, and any
    // input bytes or records remain initialized and disjoint until return.
    unsafe { command(s, id, |s| ready(s)?.set_volume(gain).map_err(code)) }
}

/// Resume explicitly after reconnection.
///
/// # Safety
/// Live serialized control handle and separate writable request ID.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_recover(s: *const MediaFacetSession, id: *mut u64) -> i32 {
    // SAFETY: the host owns control for the call, id is exclusive, and any
    // input bytes or records remain initialized and disjoint until return.
    unsafe { command(s, id, |s| ready(s)?.recover_sink().map_err(code)) }
}

/// Stop and join after release. Allows reopening.
///
/// # Safety
/// Live serialized control handle and separate writable request ID.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_stop(s: *const MediaFacetSession, id: *mut u64) -> i32 {
    // SAFETY: the host owns control for the call, id is exclusive, and any
    // input bytes or records remain initialized and disjoint until return.
    unsafe { command(s, id, |s| finish(s, false)) }
}

/// Close permanently after release. Repeats return ERR_CLOSED.
///
/// # Safety
/// Live serialized control handle and separate writable request ID.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_close(s: *const MediaFacetSession, id: *mut u64) -> i32 {
    // SAFETY: the host owns control for the call, id is exclusive, and any
    // input bytes or records remain initialized and disjoint until return.
    unsafe { command(s, id, |s| finish(s, true)) }
}

/// Collect session state and the four clock cursors.
///
/// # Safety
/// Live serialized control handle and a disjoint writable record with initialized header.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_snapshot(
    s: *const MediaFacetSession,
    out: *mut MediaFacetSnapshot,
) -> i32 {
    control(|| {
        // SAFETY: the handle remains live and the caller reserves the output prefix
        // through return. Validate the record before any observable operation.
        unsafe {
            let s = handle(s)?;
            output(out, || Ok(s.engine.snapshot().into()))
        }
    })
}

/// Collect transport statistics and request refill if possible.
///
/// # Safety
/// Live serialized control handle and a disjoint writable record with initialized header.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_stats(
    s: *const MediaFacetSession,
    out: *mut MediaFacetStats,
) -> i32 {
    control(|| {
        // SAFETY: the handle remains live and the caller reserves the output prefix
        // through return. Validate the record before any observable operation.
        unsafe {
            let s = handle(s)?;
            output(out, || {
                Ok(MediaFacetStats::convert(
                    s.token.id(),
                    s.engine.transport_stats().map_err(code)?,
                ))
            })
        }
    })
}

/// Pop at most one event. ERR_EMPTY leaves the record untouched.
///
/// # Safety
/// Live serialized control handle and a disjoint writable record with initialized header.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_poll_event(
    s: *const MediaFacetSession,
    out: *mut MediaFacetEvent,
) -> i32 {
    control(|| {
        // SAFETY: the handle remains live and the caller reserves the output prefix
        // through return. Validate the record before any observable operation.
        unsafe {
            let s = handle(s)?;
            output(out, || {
                let event = s.engine.poll_events_up_to(1).pop().ok_or(ERR_EMPTY)?;
                Ok(MediaFacetEvent::convert(s.token.id(), event))
            })
        }
    })
}

/// Notify endpoint loss (0) or reconnection (1).
///
/// # Safety
/// Live serialized control handle.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_set_connected(
    s: *const MediaFacetSession,
    connected: u32,
) -> i32 {
    control(|| {
        if connected > 1 {
            return Err(ERR_INVALID);
        }
        // SAFETY: serialized control call on a live handle.
        let s = unsafe { handle(s)? };
        ready(s)?
            .set_output_connected(connected != 0)
            .map_err(code)?;
        s.token.connected(connected != 0);
        Ok(())
    })
}

/// Report the absolute presented source position against the original media pull.
///
/// # Safety
/// Live serialized handle, unchanged media report and initialized signed time record.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_present(
    s: *const MediaFacetSession,
    report: *const MediaFacetReport,
    position: *const MediaFacetTime,
    confidence: u32,
) -> i32 {
    control(|| {
        // SAFETY: inputs remain readable and unchanged for this control call.
        let (s, r, t) = unsafe { (handle(s)?, input(report)?, input(position)?) };
        present(s, r, t, confidence)
    })
}

/// Stop admitting media. Halt the host and drain callbacks before release.
///
/// # Safety
/// Live serialized control handle.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_request_stop(s: *const MediaFacetSession) -> i32 {
    control(|| {
        // SAFETY: live control handle. The token may concurrently be rendering.
        let s = unsafe { handle(s)? };
        if s.engine.snapshot().state == PlaybackState::Closed {
            return Err(ERR_CLOSED);
        }
        s.token.request_stop();
        Ok(())
    })
}

/// Lease the sole render token. No ownership of the session transfers.
///
/// # Safety
/// Live serialized handle and disjoint writable pointer slot initialized to NULL.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_acquire(
    s: *const MediaFacetSession,
    slot: *mut *const MediaFacetRenderToken,
) -> i32 {
    control(|| {
        span(slot, 1)?;
        // SAFETY: host lends the live handle and exclusive initialized slot.
        let s = unsafe { handle(s)? };
        // SAFETY: slot points to an initialized token pointer.
        if unsafe { slot.read() }.is_null() {
            if ready(s)?.snapshot().state == PlaybackState::Closed {
                return Err(ERR_CLOSED);
            }
            s.token.acquire()?;
            // SAFETY: a lease pins the containing Box until release and slot is exclusive.
            unsafe {
                slot.write(ptr::from_ref(&s.token));
            }
            Ok(())
        } else {
            Err(ERR_TOKEN)
        }
    })
}

/// Return a token after callback exit and clear the slot.
///
/// # Safety
/// Live control handle and exclusive initialized token slot. Prevent re-entry and join all host callbacks before returning the lease.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_release(
    s: *const MediaFacetSession,
    slot: *mut *const MediaFacetRenderToken,
) -> i32 {
    control(|| {
        span(slot, 1)?;
        // SAFETY: serialized handle and initialized slot. Compare identity before
        // touching lease state. No foreign token is dereferenced.
        let (s, token) = unsafe { (handle(s)?, slot.read()) };
        if token.is_null() {
            return Err(ERR_NULL);
        }
        if !ptr::eq(token, &s.token) {
            return Err(ERR_SESSION);
        }
        s.token.release()?;
        // SAFETY: the owner has quiesced callback dispatch and lends this slot exclusively.
        unsafe {
            slot.write(ptr::null());
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn control_panic_stops_at_c_boundary() {
        extern "C" fn injected() -> i32 {
            control(|| panic!("synthetic control failure"))
        }
        assert_eq!(injected(), ERR_INTERNAL);
        assert_eq!(control(|| Err(ERR_STATE)), ERR_STATE);
    }

    #[test]
    fn failed_worker_join_still_permits_disposal() {
        use std::{io, sync::mpsc, time::Duration};
        struct FailingRead(mpsc::Sender<()>);
        impl io::Seek for FailingRead {
            fn seek(&mut self, _: io::SeekFrom) -> io::Result<u64> {
                self.0.send(()).unwrap();
                panic!("synthetic reader failure")
            }
        }
        impl io::Read for FailingRead {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                self.0.send(()).unwrap();
                panic!("synthetic reader failure")
            }
        }
        let (tx, rx) = mpsc::channel();
        let mut p = ptr::null_mut();
        let mut id = 0;
        let mut event = MediaFacetEvent::default();
        // SAFETY: test holds the unique owner and never acquires a callback
        // lease. The injected input moves into the normal session worker.
        unsafe {
            assert_eq!(mediafacet_create(&defaults(), &mut p), OK);
            let open = (*p)
                .engine
                .open(
                    mediafacet_engine::MediaInput::from_reader(FailingRead(tx)),
                    mediafacet_decode::SourceHint::new(),
                )
                .unwrap();
            rx.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_eq!(mediafacet_close(p, &mut id), ERR_INTERNAL);
            assert_eq!(mediafacet_play(p, &mut id), ERR_INTERNAL);
            let mut cancelled = 0;
            while mediafacet_poll_event(p, &mut event) == OK {
                if event.request_id == open.get() {
                    assert_eq!(event.error, ERR_CANCELLED);
                    cancelled += 1;
                }
            }
            assert_eq!(cancelled, 1);
            assert_eq!(mediafacet_destroy(&mut p), OK);
            assert!(p.is_null());
        }
    }
}
