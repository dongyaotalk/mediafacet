//! Bounded interleaved f32 transport. The callback can bind a negotiated
//! slice with [OutputBuffer::bounded] and call [Renderer::render]. Producer,
//! lifecycle and presentation operations run off-thread.
//! See ADR 0003 for the publication, admission and storage invariants.

use crate::{EngineError, SessionLimits};
use mediafacet_core::TimelineError;
use mediafacet_core::segment::Generation;
use mediafacet_decode::{MAX_FRAMES_PER_PACKET, MAX_SAMPLE_RATE, MIN_SAMPLE_RATE};
use std::sync::Arc;
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release, SeqCst},
};
use std::time::Duration;

/// Maximum negotiated period. Interleaved buffers contain one or two samples per frame.
pub const MAX_CALLBACK_FRAMES: usize = 16_384;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputFormat {
    pub sample_rate: u32,
    pub channels: u8,
    pub max_callback_frames: usize,
}

/// All quantities except bytes are source frames. The output slice is caller-owned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    pub format: OutputFormat,
    pub capacity: usize,
    pub scratch: usize,
    pub prefill: usize,
    pub low_water: usize,
    pub pcm_bytes: usize,
}

impl Geometry {
    fn new(format: OutputFormat, limits: SessionLimits, worker: bool) -> Result<Self, EngineError> {
        limits.validate()?;
        if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&format.sample_rate)
            || !matches!(format.channels, 1 | 2)
            || !(1..=MAX_CALLBACK_FRAMES).contains(&format.max_callback_frames)
        {
            return Err(EngineError::InvalidLimits);
        }
        let budget = limits.max_buffer_frames(format.sample_rate, format.channels);
        // A worker decodes one complete packet. A caller feeding borrowed PCM
        // has no engine-side staging. Neither mode has a consumer-side tail.
        let scratch = if worker {
            (budget / 2).min(MAX_FRAMES_PER_PACKET)
        } else {
            0
        };
        let capacity = budget - scratch;
        let prefill = limits
            .target_buffer_frames(format.sample_rate, format.channels)
            .min(capacity);
        Ok(Self {
            format,
            capacity,
            scratch,
            prefill,
            low_water: (prefill / 4).max(1),
            pcm_bytes: budget * usize::from(format.channels) * size_of::<f32>(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderState {
    Inactive,
    InvalidRequest,
    Priming,
    Media,
    Underrun,
    Drained,
}

/// Only `media_frames` contribute to the source cursor. Drained means submitted,
/// not presented. The consumer does not infer latency from a wall clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderReport {
    pub(crate) session_id: Option<crate::SessionId>,
    pub(crate) generation: Generation,
    pub state: RenderState,
    pub media_frames: usize,
    pub silence_frames: usize,
    pub(crate) submitted: u64,
}

impl RenderReport {
    pub fn generation(&self) -> Generation {
        self.generation
    }

    /// Cumulative media frames in this generation at the end of the pull.
    pub fn submitted(&self) -> u64 {
        self.submitted
    }
}

/// Per-generation cursors and lifetime diagnostic counters, sampled off the RT thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransportStats {
    pub geometry: Geometry,
    pub generation: Generation,
    pub queued_frames: usize,
    pub peak_queued_frames: usize,
    pub submitted: u64,
    pub presented: u64,
    pub pending_frames: usize,
    pub staged_frames: usize,
    pub peak_pending_frames: usize,
    pub latency: Duration,
    pub media_frames: u64,
    pub silence_frames: u64,
    pub underruns: u64,
    pub recoveries: u64,
    pub reconnections: u64,
    pub invalid_requests: u64,
    pub discarded_frames: u64,
    pub connected: bool,
    pub priming: bool,
    pub eof: bool,
}

// No callback-side reference counting, destructors, locks or unbounded retry.
// The writer publishes complete bursts. The reader releases individual frames
// via a single cursor at the end of each pull. Slots never move or own resources.
struct Ring {
    geometry: Geometry,
    samples: Box<[AtomicU32]>,
    generation: AtomicU64,
    written: AtomicU64,
    submitted: AtomicU64,
    eof: AtomicBool,
    enabled: AtomicBool,
    active: AtomicBool,
    gain: AtomicU32,
    priming: AtomicBool,
    media: AtomicU64,
    silence: AtomicU64,
    underruns: AtomicU64,
    recoveries: AtomicU64,
    invalid: AtomicU64,
}

/// Exclusive control and producer endpoint. Move it to transfer ownership off RT.
pub struct Producer {
    ring: Arc<Ring>,
    generation: Generation,
    presented: u64,
    peak: usize,
    discarded: u64,
    staged: usize,
    peak_pending: usize,
    reconnections: u64,
    running: bool,
    connected: bool,
}

/// Exclusive callback token. Borrow mutably on the device thread and return
/// ownership to the control thread for destruction after the last invocation.
pub struct Renderer {
    ring: Arc<Ring>,
    last_started: Option<Generation>,
    starved: bool,
    pub(crate) session_id: Option<crate::SessionId>,
}

/// Create a standalone channel for borrowed, already prepared PCM.
/// Starts paused. For the decode worker use [crate::Session::with_realtime].
pub fn channel(
    format: OutputFormat,
    limits: SessionLimits,
    generation: Generation,
) -> Result<(Producer, Renderer), EngineError> {
    create(Geometry::new(format, limits, false)?, generation)
}

pub(crate) fn worker_channel(
    format: OutputFormat,
    limits: SessionLimits,
    generation: Generation,
) -> Result<(Producer, Renderer), EngineError> {
    create(Geometry::new(format, limits, true)?, generation)
}

fn create(geometry: Geometry, generation: Generation) -> Result<(Producer, Renderer), EngineError> {
    let len = geometry.capacity * usize::from(geometry.format.channels);
    let mut samples = Vec::new();
    samples
        .try_reserve_exact(len)
        .map_err(|_| EngineError::InvalidLimits)?;
    samples.resize_with(len, || AtomicU32::new(0));
    let ring = Arc::new(Ring {
        geometry,
        samples: samples.into_boxed_slice(),
        generation: AtomicU64::new(generation.get()),
        written: AtomicU64::new(0),
        submitted: AtomicU64::new(0),
        eof: AtomicBool::new(false),
        enabled: AtomicBool::new(false),
        active: AtomicBool::new(false),
        gain: AtomicU32::new(1.0f32.to_bits()),
        priming: AtomicBool::new(true),
        media: AtomicU64::new(0),
        silence: AtomicU64::new(0),
        underruns: AtomicU64::new(0),
        recoveries: AtomicU64::new(0),
        invalid: AtomicU64::new(0),
    });
    Ok((
        Producer {
            ring: Arc::clone(&ring),
            generation,
            presented: 0,
            peak: 0,
            discarded: 0,
            staged: 0,
            peak_pending: 0,
            reconnections: 0,
            running: false,
            connected: true,
        },
        Renderer {
            ring,
            last_started: None,
            starved: false,
            session_id: None,
        },
    ))
}

impl Producer {
    pub fn geometry(&self) -> Geometry {
        self.ring.geometry
    }

    fn check(&self, generation: Generation) -> Result<(), EngineError> {
        if self.generation != generation {
            return Err(TimelineError::StaleGeneration.into());
        }
        Ok(())
    }

    // Admission and active form a two-flag SC handshake. Only control waits.
    fn quiesce(&self) {
        self.ring.enabled.store(false, SeqCst);
        while self.ring.active.load(SeqCst) {
            std::thread::park_timeout(Duration::from_micros(50));
        }
    }

    pub fn set_running(&mut self, running: bool) {
        self.running = running;
        if running && self.connected {
            self.ring.enabled.store(true, SeqCst);
        } else {
            self.quiesce();
        }
    }

    /// A temporary disconnect preserves unread data. Replacing a device or
    /// stream uses reset with a new generation and a compatible format.
    pub fn set_connected(&mut self, connected: bool) {
        if self.connected != connected {
            if connected {
                self.reconnections = self.reconnections.saturating_add(1);
            }
            self.connected = connected;
            self.set_running(self.running);
        }
    }

    pub(crate) fn staging(&mut self, frames: usize) {
        self.staged = frames;
        self.peak_pending = self
            .peak_pending
            .max(self.geometry().capacity - self.free_frames() + frames);
    }

    /// Close admission and retire every outstanding frame. Resume explicitly.
    pub fn reset(&mut self, next: Generation) -> Result<(), EngineError> {
        if next.get() <= self.generation.get() {
            return Err(TimelineError::StaleGeneration.into());
        }
        self.set_running(false);
        let ring = &self.ring;
        self.discarded = self
            .discarded
            .saturating_add(self.staged as u64)
            .saturating_add(ring.written.load(Relaxed) - ring.submitted.load(Acquire));
        self.staged = 0;
        self.generation = next;
        self.presented = 0;
        ring.written.store(0, Relaxed);
        ring.submitted.store(0, Relaxed);
        ring.eof.store(false, Relaxed);
        ring.priming.store(true, Relaxed);
        ring.generation.store(next.get(), Release);
        Ok(())
    }

    pub fn set_volume(&mut self, volume: f32) -> Result<(), EngineError> {
        if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
            return Err(EngineError::InvalidVolume);
        }
        self.ring.gain.store(volume.max(0.0).to_bits(), Release);
        Ok(())
    }

    /// Submitted but unconfirmed frames retain their credit until presentation.
    pub fn free_frames(&self) -> usize {
        self.geometry().capacity - (self.ring.written.load(Relaxed) - self.presented) as usize
    }

    /// Nonblocking, all-or-prefix write. On full, return zero and leave the
    /// suffix with the producer. A worker parks off RT until credit returns.
    pub fn push(&mut self, generation: Generation, pcm: &[f32]) -> Result<usize, EngineError> {
        self.check(generation)?;
        let ring = &self.ring;
        let channels = usize::from(ring.geometry.format.channels);
        if !pcm.len().is_multiple_of(channels) {
            return Err(EngineError::OutputFormatMismatch);
        }
        if ring.eof.load(Relaxed) {
            return Err(EngineError::InputEnded);
        }
        let frames = self.free_frames().min(pcm.len() / channels);
        let start = ring.written.load(Relaxed);
        let next = start
            .checked_add(frames as u64)
            .ok_or(EngineError::Overflow)?;
        let slot = (start % ring.geometry.capacity as u64) as usize * channels;
        let dst = ring.samples[slot..].iter().chain(&ring.samples[..slot]);
        for (cell, sample) in dst.zip(&pcm[..frames * channels]) {
            cell.store(sample.to_bits(), Relaxed);
        }
        self.peak = self
            .peak
            .max((next - ring.submitted.load(Acquire)) as usize);
        ring.written.store(next, Release);
        self.staging(self.staged.saturating_sub(frames));
        Ok(frames)
    }

    pub fn end_input(&mut self, generation: Generation) -> Result<(), EngineError> {
        self.check(generation)?;
        self.ring.eof.store(true, Release);
        Ok(())
    }

    /// Report a monotonic, generation-relative media frame count, excluding silence.
    pub fn confirm_presented(
        &mut self,
        generation: Generation,
        total: u64,
    ) -> Result<(), EngineError> {
        self.check(generation)?;
        if total < self.presented || total > self.ring.submitted.load(Acquire) {
            return Err(TimelineError::OutOfOrder.into());
        }
        self.presented = total;
        Ok(())
    }

    pub fn stats(&self) -> TransportStats {
        let r = &self.ring;
        let submitted = r.submitted.load(Acquire);
        let written = r.written.load(Relaxed);
        let pending = (written - self.presented) as usize + self.staged;
        TransportStats {
            geometry: r.geometry,
            generation: self.generation,
            queued_frames: (written - submitted) as usize,
            peak_queued_frames: self.peak,
            submitted,
            presented: self.presented,
            pending_frames: pending,
            staged_frames: self.staged,
            peak_pending_frames: self.peak_pending,
            latency: Duration::from_nanos(
                pending as u64 * 1_000_000_000 / u64::from(r.geometry.format.sample_rate),
            ),
            media_frames: r.media.load(Relaxed),
            silence_frames: r.silence.load(Relaxed),
            underruns: r.underruns.load(Relaxed),
            recoveries: r.recoveries.load(Relaxed),
            reconnections: self.reconnections,
            invalid_requests: r.invalid.load(Relaxed),
            discarded_frames: self.discarded,
            connected: self.connected,
            priming: r.priming.load(Acquire),
            eof: r.eof.load(Relaxed),
        }
    }
}

impl Drop for Producer {
    fn drop(&mut self) {
        self.quiesce();
    }
}

// Each diagnostic has a single writer. Avoid even a compare-exchange retry on RT.
fn count(counter: &AtomicU64, frames: usize) {
    counter.store(counter.load(Relaxed).saturating_add(frames as u64), Relaxed);
}

/// An initialized device slice with a hard physical size bound. Validate the
/// host's maximum buffer extent at configuration time, outside the render call.
pub struct OutputBuffer<'a>(&'a mut [f32]);

impl<'a> OutputBuffer<'a> {
    /// Bind a host slice after off-thread negotiation. Constant-time even for
    /// an invalid extent. A rejected slice stays untouched and must not play.
    pub fn bounded(samples: &'a mut [f32]) -> Option<Self> {
        (samples.len() <= MAX_CALLBACK_FRAMES * 2).then_some(Self(samples))
    }
}

impl Renderer {
    /// Reject a physically impossible host allocation off RT. Negotiated period
    /// and channel alignment errors are handled in the bounded render path.
    pub fn buffer<'a>(&mut self, samples: &'a mut [f32]) -> Result<OutputBuffer<'a>, EngineError> {
        if samples.len() > MAX_CALLBACK_FRAMES * 2 {
            samples.fill(0.0);
            count(&self.ring.invalid, 1);
            return Err(EngineError::InvalidLimits);
        }
        Ok(OutputBuffer(samples))
    }

    /// Real-time entry point. One admission attempt and at most two contiguous
    /// reads. The frame count is derived from the borrowed destination.
    pub fn render(&mut self, output: OutputBuffer<'_>) -> RenderReport {
        let r = &self.ring;
        // A closed gate needs no active lease. Recheck after acquiring one
        // so a racing reset can only precede or follow the entire media pull.
        let leased = r.enabled.load(SeqCst);
        if leased {
            r.active.store(true, SeqCst);
        }
        let enabled = leased && r.enabled.load(SeqCst);
        let generation = Generation::new(r.generation.load(Acquire)).expect("nonzero generation");
        let start = r.submitted.load(Relaxed);
        let format = r.geometry.format;
        let channels = usize::from(format.channels);
        let out = output.0;
        let frames = out.len() / channels;
        let mut taken = 0;
        let state = if frames > format.max_callback_frames || !out.len().is_multiple_of(channels) {
            count(&r.invalid, 1);
            RenderState::InvalidRequest
        } else if !enabled || frames == 0 {
            RenderState::Inactive
        } else {
            // Read EOF first so observing it also observes the final write.
            let eof = r.eof.load(Acquire);
            let ready = (r.written.load(Acquire) - start) as usize;
            let priming = r.priming.load(Relaxed);
            if eof && ready == 0 {
                r.priming.store(false, Release);
                RenderState::Drained
            } else if priming && ready < r.geometry.prefill && !eof {
                if ready == 0 && self.last_started == Some(generation) && !self.starved {
                    count(&r.underruns, 1);
                    self.starved = true;
                }
                RenderState::Priming
            } else {
                if priming && self.last_started == Some(generation) {
                    count(&r.recoveries, 1);
                }
                self.last_started = Some(generation);
                self.starved = false;
                taken = frames.min(ready);
                let gain = f32::from_bits(r.gain.load(Acquire));
                let slot = (start % r.geometry.capacity as u64) as usize * channels;
                let src = r.samples[slot..].iter().chain(&r.samples[..slot]);
                for (sample, cell) in out[..taken * channels].iter_mut().zip(src) {
                    *sample = if gain == 0.0 {
                        0.0
                    } else {
                        f32::from_bits(cell.load(Relaxed)) * gain
                    };
                }
                r.priming
                    .store(!eof && ready - taken < r.geometry.low_water, Release);
                if !eof && taken < frames {
                    count(&r.underruns, 1);
                    self.starved = true;
                    RenderState::Underrun
                } else if eof && taken == ready {
                    RenderState::Drained
                } else {
                    RenderState::Media
                }
            }
        };
        out[taken * channels..].fill(0.0);
        count(&r.silence, frames - taken);
        let submitted = start + taken as u64;
        if taken != 0 {
            count(&r.media, taken);
            r.submitted.store(submitted, Release);
        }
        if leased {
            r.active.store(false, SeqCst);
        }
        RenderReport {
            session_id: self.session_id,
            generation,
            state,
            media_frames: taken,
            silence_frames: frames - taken,
            submitted,
        }
    }
}
