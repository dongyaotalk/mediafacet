//! Black-box ABI tests. Exercise host obligations with live, nonaliasing storage.
use mediafacet_ffi::*;
use std::{
    mem::{align_of, offset_of},
    path::{Path, PathBuf},
    ptr, thread,
    time::{Duration, Instant},
};

#[test]
fn all_v1_layouts() {
    macro_rules! layout {
        ($ty:ty,$bytes:expr,$align:expr,$($field:ident=$offset:expr,)+)=>{
            assert_eq!(size_of::<$ty>(),$bytes);
            assert_eq!(align_of::<$ty>(),$align);
            $(assert_eq!(offset_of!($ty,$field),$offset);)+
        }
    }
    layout!(
        MediaFacetTime,
        24,
        8,
        size = 0,
        version = 4,
        ticks = 8,
        numerator = 16,
        denominator = 20,
    );
    layout!(
        MediaFacetConfig,
        40,
        4,
        size = 0,
        version = 4,
        sample_rate = 8,
        channels = 12,
        max_callback_frames = 16,
        target_buffer_ms = 20,
        max_buffer_ms = 24,
        max_buffer_bytes = 28,
        max_events = 32,
        reserved = 36,
    );
    layout!(
        MediaFacetSnapshot,
        336,
        8,
        size = 0,
        version = 4,
        session_id = 8,
        source_id = 16,
        track_id = 24,
        segment_id = 32,
        generation = 40,
        queued_frames = 48,
        rejected_stale_reports = 56,
        discarded_stale_blocks = 64,
        state = 72,
        sample_rate = 76,
        channels = 80,
        bits_per_sample = 84,
        container = 88,
        codec = 92,
        track_count = 96,
        connected = 100,
        worker_alive = 104,
        confidence = 108,
        volume = 112,
        last_error = 116,
        duration = 120,
        position = 144,
        anchor = 168,
        decoded = 192,
        queued = 216,
        submitted = 240,
        presented = 264,
        segment_start = 288,
        segment_end = 312,
    );
    layout!(
        MediaFacetEvent,
        88,
        8,
        size = 0,
        version = 4,
        session_id = 8,
        request_id = 16,
        generation = 24,
        buffered_frames = 32,
        kind = 40,
        command = 44,
        outcome = 48,
        from_state = 52,
        state = 56,
        error = 60,
        position = 64,
    );
    layout!(
        MediaFacetStats,
        152,
        8,
        size = 0,
        version = 4,
        session_id = 8,
        generation = 16,
        submitted = 24,
        presented = 32,
        media_frames = 40,
        silence_frames = 48,
        underruns = 56,
        recoveries = 64,
        reconnections = 72,
        invalid_requests = 80,
        discarded_frames = 88,
        latency_ns = 96,
        capacity_frames = 104,
        scratch_frames = 108,
        prefill_frames = 112,
        low_water_frames = 116,
        pcm_bytes = 120,
        queued_frames = 124,
        peak_queued_frames = 128,
        staged_frames = 132,
        pending_frames = 136,
        peak_pending_frames = 140,
        priming = 144,
        eof = 148,
    );
    layout!(
        MediaFacetReport,
        48,
        8,
        size = 0,
        version = 4,
        session_id = 8,
        generation = 16,
        submitted = 24,
        state = 32,
        media_frames = 36,
        silence_frames = 40,
        connected = 44,
    );
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../mediafacet-decode/tests/fixtures/pulse.flac")
}
fn time(frame: i64) -> MediaFacetTime {
    MediaFacetTime {
        ticks: frame,
        numerator: 1,
        denominator: 48_000,
        ..Default::default()
    }
}
fn config() -> MediaFacetConfig {
    let mut cfg = MediaFacetConfig::default();
    // SAFETY: dedicated full-sized initialized record.
    assert_eq!(unsafe { mediafacet_default_config(&mut cfg) }, OK);
    cfg
}

struct Host {
    s: *mut MediaFacetSession,
    token: *const MediaFacetRenderToken,
    id: u64,
}

impl Host {
    fn new(cfg: MediaFacetConfig) -> Self {
        let mut s = ptr::null_mut();
        // SAFETY: initialized config and exclusive NULL slot.
        assert_eq!(unsafe { mediafacet_create(&cfg, &mut s) }, OK);
        Self {
            s,
            token: ptr::null(),
            id: 0,
        }
    }
    fn open(&mut self, path: &Path) {
        let p = path.to_str().unwrap().as_bytes();
        assert_eq!(
            // SAFETY: path bytes outlive the call, owner and output are distinct.
            unsafe { mediafacet_open(self.s, p.as_ptr(), p.len() as u64, &mut self.id) },
            OK
        );
    }
    fn snapshot(&self) -> MediaFacetSnapshot {
        let mut snap = MediaFacetSnapshot::default();
        // SAFETY: Host keeps its sole handle live and lends a disjoint record.
        assert_eq!(unsafe { mediafacet_snapshot(self.s, &mut snap) }, OK);
        snap
    }
    fn stats(&self) -> MediaFacetStats {
        let mut stats = MediaFacetStats::default();
        // SAFETY: serialized access on a live host with a fresh output record.
        assert_eq!(unsafe { mediafacet_stats(self.s, &mut stats) }, OK);
        stats
    }
    fn until(&self, done: impl Fn(MediaFacetSnapshot) -> bool) -> MediaFacetSnapshot {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let snap = self.snapshot();
            if done(snap) {
                return snap;
            }
            assert!(
                snap.state != STATE_FAILED && Instant::now() < deadline,
                "{snap:?}"
            );
            thread::yield_now();
        }
    }
    fn events(&self) -> Vec<MediaFacetEvent> {
        let mut events = vec![];
        loop {
            let mut e = MediaFacetEvent::default();
            // SAFETY: live session, freshly initialized event and exclusive control.
            match unsafe { mediafacet_poll_event(self.s, &mut e) } {
                OK => events.push(e),
                ERR_EMPTY => return events,
                x => panic!("event status {x}"),
            }
        }
    }
    fn acquire(&mut self) {
        // SAFETY: empty slot held until the callback thread returns.
        assert_eq!(unsafe { mediafacet_acquire(self.s, &mut self.token) }, OK);
    }
    fn release(&mut self) {
        // SAFETY: all scoped callbacks have exited, exclusive original slot.
        assert_eq!(unsafe { mediafacet_release(self.s, &mut self.token) }, OK);
        assert!(self.token.is_null());
    }
    fn play(&mut self) {
        // SAFETY: serial command, independent id slot.
        assert_eq!(unsafe { mediafacet_play(self.s, &mut self.id) }, OK);
    }
    fn active() -> Self {
        let mut h = Self::new(config());
        h.open(&fixture());
        h.until(|s| s.state == STATE_READY);
        h.acquire();
        h.play();
        h.until(|s| s.queued_frames == 9600);
        h
    }
    fn pull(&mut self, buf: &mut [f32]) -> MediaFacetReport {
        let mut report = MediaFacetReport::default();
        assert_eq!(
            // SAFETY: live lease with initialized exclusive samples and disjoint output.
            unsafe {
                mediafacet_render_into(self.token, buf.as_mut_ptr(), buf.len() as u64, &mut report)
            },
            OK
        );
        report
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        if self.s.is_null() {
            return;
        }
        // SAFETY: sole owner. Any scoped reader has joined before drop.
        unsafe {
            if !self.token.is_null() {
                mediafacet_release(self.s, &mut self.token);
            }
            let mut e = MediaFacetEvent::default();
            while mediafacet_poll_event(self.s, &mut e) == OK {}
            mediafacet_close(self.s, &mut self.id);
            let result = mediafacet_destroy(&mut self.s);
            if !thread::panicking() {
                assert_eq!(result, OK);
            }
        }
    }
}

#[test]
fn headers_versions_lengths_and_text() {
    assert_eq!(mediafacet_abi_version(), 1);
    assert_eq!(mediafacet_capabilities() & CAP_RENDER, CAP_RENDER);
    #[repr(C)]
    struct Future {
        v1: MediaFacetConfig,
        extra: u64,
    }
    let mut bigger = Future {
        v1: config(),
        extra: 0x12345678,
    };
    bigger.v1.size = size_of::<Future>() as u32;
    let mut cfg = config();
    let mut p = ptr::null_mut();
    let mut len = 0;
    let mut bytes = [0xabu8; 64];
    // SAFETY: complete allocations for the records, explicit rejected NULLs,
    // and independent output slots. Impossible extents are rejected before use.
    unsafe {
        assert_eq!(mediafacet_default_config(&mut bigger.v1), OK);
        assert_eq!(bigger.extra, 0x12345678);
        bigger.v1.size = size_of::<Future>() as u32;
        let mut h = Host::new(config());
        assert_eq!(mediafacet_create(&bigger.v1, &mut p), OK);
        assert_eq!(mediafacet_close(p, &mut h.id), OK);
        assert_eq!(mediafacet_destroy(&mut p), OK);
        assert!(p.is_null());
        cfg.version = 2;
        assert_eq!(mediafacet_create(&cfg, &mut p), ERR_VERSION);
        cfg.version = 1;
        cfg.size -= 1;
        assert_eq!(mediafacet_create(&cfg, &mut p), ERR_BUFFER);
        cfg = config();
        cfg.channels = 257;
        assert_eq!(mediafacet_create(&cfg, &mut p), ERR_INVALID);
        for bad in [
            MediaFacetConfig {
                max_events: 5,
                ..config()
            },
            MediaFacetConfig {
                max_buffer_ms: 501,
                ..config()
            },
            MediaFacetConfig {
                max_buffer_bytes: 4_194_305,
                ..config()
            },
            MediaFacetConfig {
                max_callback_frames: 16_385,
                ..config()
            },
            MediaFacetConfig {
                reserved: 1,
                ..config()
            },
        ] {
            assert_eq!(mediafacet_create(&bad, &mut p), ERR_INVALID);
        }
        assert!(p.is_null());
        assert_eq!(mediafacet_create(ptr::null(), &mut p), ERR_NULL);
        assert_eq!(mediafacet_snapshot(h.s, ptr::null_mut()), ERR_NULL);
        assert_eq!(mediafacet_play(ptr::null(), &mut h.id), ERR_NULL);
        assert_eq!(mediafacet_open(h.s, ptr::null(), 1, &mut h.id), ERR_NULL);
        assert_eq!(
            mediafacet_open(h.s, bytes.as_ptr(), 0, &mut h.id),
            ERR_INVALID
        );
        assert_eq!(
            mediafacet_open(h.s, bytes.as_ptr(), u64::MAX, &mut h.id),
            ERR_OVERFLOW
        );
        assert_eq!(mediafacet_open(h.s, bytes.as_ptr(), 1, &mut h.id), ERR_UTF8);
        let long = vec![b'p'; 65_537];
        assert_eq!(
            mediafacet_open(h.s, long.as_ptr(), long.len() as u64, &mut h.id),
            ERR_INVALID
        );
        assert_eq!(
            mediafacet_open(h.s, b"a\0b".as_ptr(), 3, &mut h.id),
            ERR_INVALID
        );
        assert_eq!(
            mediafacet_error_text(ERR_IO, ptr::null_mut(), 0, &mut len),
            OK
        );
        assert!(len > 1 && len < 64);
        assert_eq!(
            mediafacet_error_text(ERR_IO, bytes.as_mut_ptr(), len - 1, &mut len),
            ERR_BUFFER
        );
        assert_eq!(bytes, [0xab; 64]);
        assert_eq!(
            mediafacet_error_text(ERR_IO, bytes.as_mut_ptr(), len, &mut len),
            OK
        );
        assert_eq!(bytes[len as usize - 1], 0);
        assert_eq!(bytes[len as usize], 0xab);
        assert!(std::str::from_utf8(&bytes[..len as usize - 1]).is_ok());
        assert_eq!(
            mediafacet_error_text(i32::MIN, ptr::null_mut(), 0, &mut len),
            OK
        );
        assert!(len > 1);
        assert_eq!(
            mediafacet_error_text(ERR_IO, bytes.as_mut_ptr(), u64::MAX, &mut len),
            ERR_OVERFLOW
        );
    }
}

#[test]
fn accepted_open_resolves_failure_and_queue_pressure_preserves_terminal_events() {
    let mut cfg = config();
    cfg.max_events = 6;
    let mut h = Host::new(cfg);
    h.open(&fixture().with_file_name("missing-input.flac"));
    let failed = h.until(|s| s.state == STATE_FAILED);
    assert_eq!(failed.last_error, ERR_IO);
    let mut short = MediaFacetEvent {
        size: 8,
        ..Default::default()
    };
    assert_eq!(
        // SAFETY: short advertised size is backed by a fully valid event allocation.
        unsafe { mediafacet_poll_event(h.s, &mut short) },
        ERR_BUFFER
    );
    let events = h.events();
    assert!(events.iter().any(|e| e.kind == EVENT_COMMAND
        && e.request_id == h.id
        && e.outcome == OUTCOME_FAILED
        && e.error == ERR_IO));
    h.open(&fixture().with_file_name("fixture-manifest.json"));
    let bad = h.until(|s| s.state == STATE_FAILED);
    assert_eq!(bad.last_error, ERR_FORMAT);
    h.events();
    h.open(&fixture());
    h.until(|s| s.state == STATE_READY);
    h.events();
    // SAFETY: all calls are serialized and borrow only independent output slots.
    unsafe {
        for _ in 0..6 {
            assert_eq!(mediafacet_set_volume(h.s, 0.5, &mut h.id), OK);
        }
        let last = h.id;
        assert_eq!(mediafacet_set_volume(h.s, 1., &mut h.id), ERR_QUEUE);
        assert_eq!(h.id, last);
        assert_eq!(mediafacet_close(h.s, &mut h.id), ERR_QUEUE);
        assert_eq!(h.snapshot().volume, 0.5);
        let events = h.events();
        assert_eq!(events.len(), 6);
        for (i, e) in events.iter().enumerate() {
            assert_eq!(e.request_id, last - 5 + i as u64);
            assert_eq!(e.outcome, OUTCOME_COMPLETED);
        }
        assert_eq!(mediafacet_close(h.s, &mut h.id), OK);
    }
}

#[test]
fn leases_feedback_and_replacement_are_session_local() {
    let (mut a, mut b) = (Host::active(), Host::active());
    let mut duplicate = ptr::null();
    let mut buf = [0.; 512];
    let mut reference = [0.; 512];
    // SAFETY: two live owners, no simultaneous callbacks. Failed operations
    // never transfer ownership. Each returned report is an independent copy.
    unsafe {
        assert_eq!(mediafacet_acquire(a.s, &mut duplicate), ERR_TOKEN);
        assert!(duplicate.is_null());
        assert_eq!(mediafacet_release(b.s, &mut a.token), ERR_SESSION);
        assert_eq!(mediafacet_stop(a.s, &mut a.id), ERR_BUSY);
        assert_eq!(mediafacet_close(a.s, &mut a.id), ERR_BUSY);
        assert_eq!(mediafacet_destroy(&mut a.s), ERR_BUSY);
        for gain in [-0.1, 1.01, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(mediafacet_set_volume(a.s, gain, &mut a.id), ERR_INVALID);
        }
        assert_eq!(mediafacet_set_volume(a.s, 0.5, &mut a.id), OK);
        assert_eq!(mediafacet_set_volume(b.s, 1., &mut b.id), OK);
        // The reviewed signal starts with 4800 silent stereo frames.
        for _ in 0..5 {
            for host in [&mut a, &mut b] {
                assert_eq!(host.pull(&mut [0.; 1920]).media_frames, 960);
            }
        }
        let old = a.pull(&mut buf);
        let other = b.pull(&mut reference);
        assert_eq!(old.media_frames, 256);
        assert_eq!(old.generation, other.generation);
        assert_ne!(old.session_id, other.session_id);
        assert!(reference.iter().any(|x| *x != 0.));
        assert_eq!(buf, reference.map(|v| v * 0.5));
        assert_eq!(
            mediafacet_present(b.s, &old, &time(4864), CONFIDENCE_EXACT),
            ERR_SESSION
        );
        assert_eq!(b.snapshot().presented.denominator, 0);
        assert_eq!(
            mediafacet_present(a.s, &old, &time(-5), CONFIDENCE_ESTIMATED),
            OK
        );
        assert_eq!(a.snapshot().presented.ticks, 0);
        let s = a.snapshot();
        assert!(s.decoded.ticks >= s.queued.ticks && s.queued.ticks >= s.submitted.ticks);
        assert_eq!((s.submitted.ticks, s.position.ticks), (5056, 0));
        assert_eq!(
            mediafacet_present(a.s, &old, &time(5057), CONFIDENCE_EXACT),
            ERR_ORDER
        );
        assert_eq!(mediafacet_present(a.s, &old, &time(4900), 77), ERR_INVALID);
        assert_eq!(
            mediafacet_present(a.s, &old, &time(4900), CONFIDENCE_ESTIMATED),
            OK
        );
        assert_eq!(a.snapshot().confidence, CONFIDENCE_ESTIMATED);
        assert_eq!(
            mediafacet_present(a.s, &old, &time(4899), CONFIDENCE_EXACT),
            ERR_ORDER
        );
        assert_eq!(mediafacet_set_volume(a.s, 0., &mut a.id), OK);
        assert_eq!(a.pull(&mut buf).media_frames, 256);
        assert_eq!(buf, [0.; 512]);
        assert_eq!(
            mediafacet_present(a.s, &old, &time(5100), CONFIDENCE_EXACT),
            ERR_ORDER
        );
        assert_eq!(a.snapshot().position.ticks, 4900);
        a.open(&fixture());
        let fresh = a.until(|s| s.state == STATE_READY);
        assert!(fresh.generation > old.generation);
        assert_ne!(fresh.source_id, s.source_id);
        assert_eq!(
            mediafacet_present(a.s, &old, &time(256), CONFIDENCE_EXACT),
            ERR_STALE
        );
        assert_eq!(a.pull(&mut buf).media_frames, 0);
        assert_eq!(b.pull(&mut reference).media_frames, 256);
    }
}

#[test]
fn rapid_seek_stays_paused_then_segment_drains_exactly() {
    let mut h = Host::active();
    let mut data = [1.; 128];
    let old = h.pull(&mut data);
    let mut generation = old.generation;
    // SAFETY: serialized control and pulls on a leased token. Each time input
    // lives through the call. Reports are copied before buffer reuse.
    unsafe {
        assert_eq!(mediafacet_pause(h.s, &mut h.id), OK);
        assert_eq!(mediafacet_seek(h.s, &time(-1), &mut h.id), ERR_INVALID);
        assert_eq!(
            mediafacet_seek(h.s, &MediaFacetTime::default(), &mut h.id),
            ERR_INVALID
        );
        let first = h.id + 1;
        for i in 1..=10 {
            assert_eq!(mediafacet_seek(h.s, &time(100 * i), &mut h.id), OK);
            assert_eq!(h.id, first + i as u64 - 1);
            let next = h.snapshot().generation;
            assert!(next > generation);
            generation = next;
        }
        let paused = h.until(|s| s.state == STATE_PAUSED);
        assert_eq!(paused.position.ticks, 1000);
        assert_eq!(h.pull(&mut data).media_frames, 0);
        assert_eq!(data, [0.; 128]);
        assert_eq!(
            mediafacet_present(h.s, &old, &time(64), CONFIDENCE_EXACT),
            ERR_STALE
        );
        let events = h.events();
        for id in first..=h.id {
            let mut commands = events.iter().filter(|e| e.request_id == id);
            let e = commands.next().unwrap();
            assert!(commands.next().is_none());
            assert_eq!(e.command, COMMAND_SEEK);
            if id < h.id && e.outcome == OUTCOME_CANCELLED {
                assert_eq!(e.error, ERR_CANCELLED);
            } else {
                assert_eq!((e.outcome, e.error), (OUTCOME_COMPLETED, OK));
            }
        }
        assert_eq!(
            mediafacet_set_segment(h.s, 1, &time(5), &time(5), &mut h.id),
            ERR_INVALID
        );
        assert_eq!(
            mediafacet_set_segment(h.s, 2, &time(24000), &time(24023), &mut h.id),
            OK
        );
        let seg = h.until(|s| s.state == STATE_PAUSED);
        assert_eq!(
            (
                seg.segment_id,
                seg.segment_start.ticks,
                seg.segment_end.ticks
            ),
            (2, 24000, 24023)
        );
        assert_eq!(mediafacet_seek(h.s, &time(24024), &mut h.id), ERR_INVALID);
        h.play();
        h.until(|_| h.stats().eof != 0);
        data.fill(1.);
        let tail = h.pull(&mut data);
        assert_eq!(
            (tail.media_frames, tail.silence_frames, tail.state),
            (23, 41, RENDER_DRAINED)
        );
        assert_eq!(data[46..], [0.; 82]);
        assert_eq!(h.snapshot().position.ticks, 24000);
        assert_eq!(
            mediafacet_present(h.s, &tail, &time(24023), CONFIDENCE_EXACT),
            OK
        );
        assert_eq!(h.until(|s| s.state == STATE_ENDED).position.ticks, 24023);
        assert_eq!(h.events().iter().filter(|e| e.kind == EVENT_EOF).count(), 1);
        assert_eq!(mediafacet_clear_segment(h.s, &mut h.id), OK);
        assert_eq!(h.until(|s| s.state == STATE_PAUSED).segment_id, 0);
    }
}

#[test]
fn bounded_pulls_and_explicit_recovery() {
    let mut h = Host::active();
    let mut data = vec![1.; 32769];
    let mut r = MediaFacetReport::default();
    // SAFETY: every nonempty extent is backed by initialized floats. Rejected
    // NULLs never form references. The report has independent live storage.
    unsafe {
        let p = data.as_mut_ptr();
        assert_eq!(
            mediafacet_render_into(h.token, p, 32769, &mut r),
            ERR_BUFFER
        );
        assert!(data.iter().all(|v| *v == 1.));
        assert_eq!(r, MediaFacetReport::default());
        assert_eq!(
            mediafacet_render_into(h.token, ptr::null_mut(), 2, &mut r),
            ERR_NULL
        );
        assert_eq!(
            mediafacet_render_into(h.token, ptr::null_mut(), 0, &mut r),
            OK
        );
        assert_eq!(r.media_frames, 0);
        for n in [3, 2050, 32768] {
            data.fill(1.);
            assert_eq!(
                mediafacet_render_into(h.token, data.as_mut_ptr(), n, &mut r),
                ERR_INVALID
            );
            assert_eq!(r.state, RENDER_INVALID);
            assert!(data[..n as usize].iter().all(|v| *v == 0.));
            assert_eq!(data[n as usize], 1.);
        }
        assert_eq!(h.stats().invalid_requests, 3);
        assert_eq!(h.pull(&mut data[..2]).media_frames, 1);
        assert_eq!(h.pull(&mut data[..126]).media_frames, 63);
        assert_eq!(mediafacet_set_connected(h.s, 0), OK);
        assert_eq!(h.snapshot().state, STATE_INTERRUPTED);
        assert_eq!(mediafacet_recover(h.s, &mut h.id), ERR_DISCONNECTED);
        let offline = h.pull(&mut data[..64]);
        assert_eq!(
            (
                offline.connected,
                offline.media_frames,
                offline.silence_frames
            ),
            (0, 0, 32)
        );
        assert_eq!(mediafacet_set_connected(h.s, 1), OK);
        assert_eq!(h.pull(&mut data[..64]).media_frames, 0);
        assert_eq!(mediafacet_recover(h.s, &mut h.id), OK);
        let next = h.pull(&mut data[..64]);
        assert_eq!((next.connected, next.submitted), (1, 96));
    }
}

struct Signal(PathBuf);
impl Signal {
    fn new(name: &str, data: &[u8]) -> Self {
        use std::io::Write;
        let path =
            std::env::temp_dir().join(format!("mediafacet-ffi-{}-{name}", std::process::id()));
        let mut file = std::fs::File::create_new(&path).unwrap();
        let signal = Self(path);
        file.write_all(data).unwrap();
        signal
    }
}
impl Drop for Signal {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).unwrap();
    }
}

#[test]
fn unknown_duration_waits_for_last_presented_frame() {
    let mut flac = std::fs::read(fixture()).unwrap();
    // Only clear STREAMINFO's 36-bit total sample count.
    flac[21] &= 0xf0;
    flac[22..26].fill(0);
    let signal = Signal::new("unknown.flac", &flac);
    let mut cfg = config();
    cfg.target_buffer_ms = 125;
    cfg.max_callback_frames = 6000;
    let mut h = Host::new(cfg);
    h.open(&signal.0);
    assert_eq!(h.until(|s| s.state == STATE_READY).duration.denominator, 0);
    h.acquire();
    h.play();
    let mut samples = vec![0.; 12000];
    for i in 1..=10 {
        h.until(|s| s.queued_frames == 6000);
        let r = h.pull(&mut samples);
        assert_eq!(r.media_frames, 6000);
        assert_eq!(h.snapshot().position.ticks, (i - 1) * 6000);
        // SAFETY: test-only immediate presentation with matching report, no concurrent control.
        let status = unsafe { mediafacet_present(h.s, &r, &time(i * 6000), CONFIDENCE_EXACT) };
        assert_eq!(status, OK);
    }
    assert_eq!(h.until(|s| s.state == STATE_ENDED).position.ticks, 60000);
    assert_eq!(h.stats().pending_frames, 0);
    assert_eq!(h.events().iter().filter(|e| e.kind == EVENT_EOF).count(), 1);
}

#[test]
fn mono_requires_matching_format() {
    let mut wave=b"RIFF\x24\x01\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data\0\x01\0\0".to_vec();
    for i in 1..=128i16 {
        wave.extend(i.to_le_bytes());
    }
    let signal = Signal::new("mono.wav", &wave);
    let mut cfg = config();
    let p = signal.0.to_str().unwrap().as_bytes();
    // SAFETY: the path is borrowed for the call. Only the config is writable.
    let status = unsafe { mediafacet_probe_config(p.as_ptr(), p.len() as u64, &mut cfg) };
    assert_eq!(status, OK);
    assert_eq!((cfg.channels, cfg.sample_rate), (1, 48000));
    let mut h = Host::new(cfg);
    h.open(&fixture());
    assert_eq!(h.until(|s| s.state == STATE_FAILED).last_error, ERR_FORMAT);
    h.open(&signal.0);
    assert_eq!(h.until(|s| s.state == STATE_READY).channels, 1);
    h.acquire();
    h.play();
    h.until(|_| h.stats().eof == 1);
    let mut buf = [0.; 127];
    assert_eq!(h.pull(&mut buf).media_frames, 127);
    for (i, x) in buf.iter().enumerate() {
        assert_eq!(*x, (i + 1) as f32 / 32768.);
    }
    let last = h.pull(&mut buf);
    assert_eq!((last.media_frames, last.silence_frames), (1, 126));
    // SAFETY: original media report and absolute device estimate. Only the
    // known endpoint can clamp a signed observation beyond the final frame.
    let status = unsafe { mediafacet_present(h.s, &last, &time(129), CONFIDENCE_ESTIMATED) };
    assert_eq!(status, OK);
    assert_eq!(h.until(|s| s.state == STATE_ENDED).position.ticks, 128);
}

#[test]
fn callback_exits_before_worker_join_and_reopen() {
    use std::sync::mpsc::sync_channel;
    let mut h = Host::active();
    let before = h.snapshot();
    let (entered, started) = sync_channel(0);
    let (halt, stopping) = sync_channel(0);
    // SAFETY: the Box stays pinned by its lease until the entire scope exits.
    let token = unsafe { &*h.token };
    thread::scope(|scope| {
        let callback = scope.spawn(move || {
            let mut data = [1.; 64];
            let mut r = MediaFacetReport::default();
            // SAFETY: single callback owner, exclusive initialized sample and output storage.
            unsafe {
                assert_eq!(
                    mediafacet_render_into(token, data.as_mut_ptr(), 64, &mut r),
                    OK
                );
                assert_eq!(r.media_frames, 32);
                entered.send(()).unwrap();
                stopping.recv_timeout(Duration::from_secs(10)).unwrap();
                data.fill(1.);
                assert_eq!(
                    mediafacet_render_into(token, data.as_mut_ptr(), 64, &mut r),
                    ERR_STOPPING
                );
                assert_eq!((r.submitted, r.silence_frames), (32, 32));
                assert_eq!(data, [0.; 64]);
            }
        });
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        // SAFETY: only the control owner issues commands. No destruction races the callback.
        unsafe {
            assert_eq!(mediafacet_request_stop(h.s), OK);
            assert_eq!(mediafacet_play(h.s, &mut h.id), ERR_STOPPING);
            assert_eq!(mediafacet_stop(h.s, &mut h.id), ERR_BUSY);
            assert_eq!(mediafacet_close(h.s, &mut h.id), ERR_BUSY);
        }
        halt.send(()).unwrap();
        callback.join().unwrap();
    });
    h.release();
    // SAFETY: callback has joined, the lease was returned and the only
    // remaining owner holds the slot through destruction and NULL retry.
    unsafe {
        assert_eq!(mediafacet_stop(h.s, &mut h.id), OK);
        let stopped = h.snapshot();
        assert_eq!((stopped.state, stopped.worker_alive), (STATE_IDLE, 0));
        assert_eq!(mediafacet_destroy(&mut h.s), ERR_STATE);
        h.open(&fixture());
        let ready = h.until(|s| s.state == STATE_READY);
        assert!(ready.generation > before.generation);
        h.acquire();
        h.play();
        h.until(|s| s.queued_frames == 9600);
        assert_eq!(h.pull(&mut [0.; 8]).media_frames, 4);
        h.release();
        assert_eq!(mediafacet_close(h.s, &mut h.id), OK);
        assert_eq!(h.snapshot().worker_alive, 0);
        assert_eq!(mediafacet_close(h.s, &mut h.id), ERR_CLOSED);
        assert_eq!(mediafacet_acquire(h.s, &mut h.token), ERR_CLOSED);
        assert_eq!(mediafacet_destroy(&mut h.s), OK);
        assert!(h.s.is_null());
        assert_eq!(mediafacet_destroy(&mut h.s), OK);
    }
}

#[test]
fn render_probe_counts_no_allocations_or_frees() {
    use allocation_counter::{AllocationInfo, measure};
    let outside = Box::new(5u32);
    let probe = measure(|| {
        drop(std::hint::black_box(outside));
        drop(std::hint::black_box(Box::new(6u32)));
    });
    assert!(probe.count_total > 0 && probe.count_current < 0);
    let mut cfg = config();
    cfg.max_callback_frames = 10000;
    let mut h = Host::new(cfg);
    h.open(&fixture());
    h.until(|s| s.state == STATE_READY);
    h.acquire();
    h.play();
    h.until(|s| s.queued_frames == 9600);
    let mut buf = vec![1.; 20000];
    let mut report = MediaFacetReport::default();
    let counts = measure(|| {
        let first = h.pull(&mut buf);
        assert_eq!(
            (first.state, first.media_frames, first.silence_frames),
            (RENDER_UNDERRUN, 9600, 400)
        );
        assert!(buf[19200..].iter().all(|v| *v == 0.));
        for _ in 0..1000 {
            std::hint::black_box(h.pull(&mut buf[..128]));
            // SAFETY: live token with independent initialized outputs. Odd extent is in bounds.
            let err = unsafe { mediafacet_render_into(h.token, buf.as_mut_ptr(), 3, &mut report) };
            assert_eq!(err, ERR_INVALID);
        }
    });
    assert_eq!(counts, AllocationInfo::default());
    assert_eq!(h.stats().invalid_requests, 1000);
    assert_eq!(h.snapshot().position.ticks, 0);
}
