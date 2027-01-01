//! One stable token per session. Only the renderer needs interior mutability.
use super::*;
use mediafacet_engine::transport::{MAX_CALLBACK_FRAMES, OutputBuffer, RenderState, Renderer};
use std::{
    cell::UnsafeCell,
    slice,
    sync::atomic::{
        AtomicBool, AtomicU8,
        Ordering::{AcqRel, Acquire, Release},
    },
};

const IDLE: u8 = 0;
const LEASED: u8 = 1;
const ACTIVE: u8 = 2;

/// Opaque, borrowed from its containing session. All state changes except the
/// single callback admission and exit belong to the serialized control owner.
pub struct MediaFacetRenderToken {
    id: u64,
    channels: usize,
    lease: AtomicU8,
    stop: AtomicBool,
    connected: AtomicBool,
    renderer: UnsafeCell<Renderer>,
}

// SAFETY: Renderer is Send. Only the ACTIVE owner accesses the UnsafeCell.
// A release store on exit and acquiring CAS on entry serialize renderer
// accesses even when the callback moves threads. Other shared fields are
// immutable or atomic. The session cannot be freed with an outstanding lease.
unsafe impl Sync for MediaFacetRenderToken {}

struct Active<'a>(&'a AtomicU8);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.store(LEASED, Release);
    }
}

impl MediaFacetRenderToken {
    pub(super) fn new(id: u64, channels: u8, renderer: Renderer) -> Self {
        fn require_send<T: Send>() {}
        require_send::<Renderer>();
        Self {
            id,
            channels: channels.into(),
            lease: AtomicU8::new(IDLE),
            stop: AtomicBool::new(false),
            connected: AtomicBool::new(true),
            renderer: UnsafeCell::new(renderer),
        }
    }
    pub(super) fn id(&self) -> u64 {
        self.id
    }
    pub(super) fn busy(&self) -> bool {
        self.lease.load(Acquire) != IDLE
    }
    pub(super) fn connected(&self, yes: bool) {
        self.connected.store(yes, Release);
    }
    pub(super) fn request_stop(&self) {
        self.stop.store(true, Release);
    }
    pub(super) fn stopping(&self) -> bool {
        self.stop.load(Acquire)
    }
    pub(super) fn reset_stop(&self) {
        self.stop.store(false, Release);
    }
    pub(super) fn acquire(&self) -> Check {
        self.lease
            .compare_exchange(IDLE, LEASED, AcqRel, Acquire)
            .map(|_| ())
            .map_err(|_| ERR_TOKEN)
    }
    pub(super) fn release(&self) -> Check {
        self.lease
            .compare_exchange(LEASED, IDLE, AcqRel, Acquire)
            .map(|_| ())
            .map_err(|_| ERR_BUSY)
    }
    fn enter(&self) -> Check<Active<'_>> {
        self.lease
            .compare_exchange(LEASED, ACTIVE, Acquire, Acquire)
            .map(|_| Active(&self.lease))
            .map_err(|_| ERR_BUSY)
    }
}

/// Only RT entry. Pull into initialized interleaved floats. Count is samples, not frames.
///
/// # Safety
/// Live lease until callback exit. out has a readable header and disjoint writable extent. samples is exclusive, initialized and writable for the requested count. NULL is valid for zero samples. No overlapping calls on the token.
// SAFETY: this unique v1 export matches the public C prototype.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mediafacet_render_into(
    token: *const MediaFacetRenderToken,
    samples: *mut f32,
    sample_count: u64,
    out: *mut MediaFacetReport,
) -> i32 {
    if sample_count > (MAX_CALLBACK_FRAMES * 2) as u64 {
        return ERR_BUFFER;
    }
    if let Err(e) = span(token, 1).and_then(|_| span(out, 1)) {
        return e;
    }
    // SAFETY: even a short output advertises a readable header.
    if let Err(e) = unsafe { record(out) } {
        return e;
    }
    if sample_count != 0
        && let Err(e) = span(samples, sample_count)
    {
        return e;
    }
    // SAFETY: the host pins the lease until all entered callbacks exit.
    let token = unsafe { &*token };
    let Ok(_active) = token.enter() else {
        return ERR_BUSY;
    };
    let dst = if sample_count == 0 {
        &mut [][..]
    } else {
        // SAFETY: checked alignment, address arithmetic and hard cap. The host
        // provides initialized floats within a single exclusive allocation.
        unsafe { slice::from_raw_parts_mut(samples, sample_count as usize) }
    };
    let stopping = token.stopping();
    let connected = token.connected.load(Acquire);
    // SAFETY: only the successful LEASED -> ACTIVE transition can access the
    // renderer. The guard restores LEASED after the last use and report write.
    let renderer = unsafe { &mut *token.renderer.get() };
    let requested = if stopping { &mut [][..] } else { &mut *dst };
    let Some(buffer) = OutputBuffer::bounded(requested) else {
        return ERR_BUFFER;
    };
    let r = renderer.render(buffer);
    let (state, status) = match r.state {
        RenderState::Inactive => (RENDER_INACTIVE, OK),
        RenderState::InvalidRequest => (RENDER_INVALID, ERR_INVALID),
        RenderState::Priming => (RENDER_PRIMING, OK),
        RenderState::Media => (RENDER_MEDIA, OK),
        RenderState::Underrun => (RENDER_UNDERRUN, OK),
        RenderState::Drained => (RENDER_DRAINED, OK),
    };
    let mut report = MediaFacetReport {
        session_id: token.id,
        generation: r.generation().get(),
        submitted: r.submitted(),
        state,
        media_frames: r.media_frames as u32,
        silence_frames: r.silence_frames as u32,
        connected: connected.into(),
        ..MediaFacetReport::default()
    };
    if stopping {
        dst.fill(0.);
        report.silence_frames = (dst.len() / token.channels) as u32;
    }
    // SAFETY: checked v1 extent, exclusive output independent of samples and token.
    unsafe {
        out.write(report);
    }
    if stopping { ERR_STOPPING } else { status }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn admitted_callback_excludes_release_and_reentry() {
        let (_s, renderer) = Session::with_realtime(
            SessionLimits::default(),
            OutputFormat {
                channels: 1,
                sample_rate: 48000,
                max_callback_frames: 256,
            },
        )
        .unwrap();
        let t = MediaFacetRenderToken::new(1, 1, renderer);
        t.acquire().unwrap();
        let active = t.enter().unwrap();
        assert!(matches!(t.enter(), Err(ERR_BUSY)));
        assert_eq!(t.release(), Err(ERR_BUSY));
        t.request_stop();
        drop(active);
        t.release().unwrap();
        assert!(!t.busy());
    }
}
