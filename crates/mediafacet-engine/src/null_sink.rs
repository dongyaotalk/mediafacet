//! Controllable deterministic headless sink (`NullSink`) with O(1) counters and optional PCM tap.

use crate::EngineError;
use mediafacet_core::segment::Generation;
use mediafacet_core::time::MediaTime;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

const MAX_TRACKED_GENERATIONS: usize = 64;

/// A rendered PCM block captured by an optional bounded [`NullSink`] tap.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderedBlock {
    pub generation: Generation,
    pub start: MediaTime,
    pub sample_rate: u32,
    pub channels: u8,
    pub frames: usize,
    pub samples: Vec<f32>,
}

/// Snapshot of counters and connection status reported by [`NullSink`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NullSinkStats {
    pub connected: bool,
    pub total_rendered_frames: u64,
    pub total_silence_frames: u64,
    pub write_calls: u64,
    pub last_generation: Option<Generation>,
    pub tap_truncated: bool,
}

#[derive(Debug)]
struct NullSinkInner {
    connected: bool,
    total_rendered_frames: u64,
    total_silence_frames: u64,
    write_calls: u64,
    last_generation: Option<Generation>,
    frames_by_generation: VecDeque<(Generation, u64)>,
    tap_capacity_frames: usize,
    tapped_frames: usize,
    tap_truncated: bool,
    tapped: Vec<RenderedBlock>,
}

impl NullSinkInner {
    fn new(tap_capacity_frames: usize) -> Self {
        Self {
            connected: true,
            total_rendered_frames: 0,
            total_silence_frames: 0,
            write_calls: 0,
            last_generation: None,
            frames_by_generation: VecDeque::new(),
            tap_capacity_frames,
            tapped_frames: 0,
            tap_truncated: false,
            tapped: Vec::new(),
        }
    }

    fn record_generation_frames(&mut self, generation: Generation, frames: u64) {
        if let Some((_, count)) = self
            .frames_by_generation
            .iter_mut()
            .find(|(gen_id, _)| *gen_id == generation)
        {
            *count = count.saturating_add(frames);
            return;
        }
        if self.frames_by_generation.len() >= MAX_TRACKED_GENERATIONS {
            self.frames_by_generation.pop_front();
        }
        self.frames_by_generation.push_back((generation, frames));
    }
}

/// Controllable deterministic headless audio sink.
///
/// Cloning `NullSink` shares the underlying sink state so callers and tests can inspect
/// rendered frames or simulate device disconnect/recovery without owning the session lock.
#[derive(Clone, Debug)]
pub struct NullSink {
    inner: Arc<Mutex<NullSinkInner>>,
}

impl Default for NullSink {
    fn default() -> Self {
        Self::new()
    }
}

impl NullSink {
    /// Create a connected `NullSink` in O(1) counter-only mode (no PCM sample retention).
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(NullSinkInner::new(0))),
        }
    }

    /// Create a connected `NullSink` with a bounded PCM capture tap holding up to
    /// `max_tapped_frames` rendered frames for deterministic sample verification.
    pub fn with_tap_capacity(max_tapped_frames: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(NullSinkInner::new(max_tapped_frames))),
        }
    }

    /// Returns `true` when the sink accepts submitted PCM blocks.
    pub fn is_connected(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .connected
    }

    /// Toggle sink availability to simulate recoverable device disconnects.
    pub fn set_connected(&self, connected: bool) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .connected = connected;
    }

    /// Submit an interleaved `f32` PCM block for `generation`.
    pub fn write_block(
        &self,
        generation: Generation,
        start: MediaTime,
        sample_rate: u32,
        channels: u8,
        samples: &[f32],
    ) -> Result<usize, EngineError> {
        let ch = usize::from(channels);
        if ch == 0 || !samples.len().is_multiple_of(ch) {
            return Err(EngineError::InvalidLimits);
        }
        let frames = samples.len() / ch;
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !inner.connected {
            return Err(EngineError::SinkDisconnected);
        }
        if frames == 0 {
            return Ok(0);
        }
        inner.total_rendered_frames = inner.total_rendered_frames.saturating_add(frames as u64);
        inner.write_calls = inner.write_calls.saturating_add(1);
        inner.last_generation = Some(generation);
        inner.record_generation_frames(generation, frames as u64);

        if inner.tap_capacity_frames > 0 {
            let remaining = inner
                .tap_capacity_frames
                .saturating_sub(inner.tapped_frames);
            if remaining == 0 {
                inner.tap_truncated = true;
            } else {
                let keep_frames = frames.min(remaining);
                if keep_frames < frames {
                    inner.tap_truncated = true;
                }
                inner.tapped_frames += keep_frames;
                inner.tapped.push(RenderedBlock {
                    generation,
                    start,
                    sample_rate,
                    channels,
                    frames: keep_frames,
                    samples: samples[..keep_frames * ch].to_vec(),
                });
            }
        }

        Ok(frames)
    }

    /// Account for zero-filled underrun silence frames separately from source media frames.
    pub fn write_silence(&self, frames: usize) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.total_silence_frames = inner.total_silence_frames.saturating_add(frames as u64);
    }

    /// Return current sink counters and connection state.
    pub fn stats(&self) -> NullSinkStats {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        NullSinkStats {
            connected: inner.connected,
            total_rendered_frames: inner.total_rendered_frames,
            total_silence_frames: inner.total_silence_frames,
            write_calls: inner.write_calls,
            last_generation: inner.last_generation,
            tap_truncated: inner.tap_truncated,
        }
    }

    /// Return the total number of source PCM frames rendered under `generation`.
    pub fn frames_for_generation(&self, generation: Generation) -> u64 {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .frames_by_generation
            .iter()
            .find(|(gen_id, _)| *gen_id == generation)
            .map_or(0, |(_, count)| *count)
    }

    /// Clone all tapped [`RenderedBlock`] entries.
    pub fn tapped_blocks(&self) -> Vec<RenderedBlock> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tapped
            .clone()
    }

    /// Collect all tapped interleaved `f32` PCM samples belonging to `generation`.
    pub fn tapped_samples_for_generation(&self, generation: Generation) -> Vec<f32> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for block in &inner.tapped {
            if block.generation == generation {
                out.extend_from_slice(&block.samples);
            }
        }
        out
    }

    /// Clear retained tap buffers without resetting cumulative counters.
    pub fn clear_tap(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.tapped.clear();
        inner.tapped_frames = 0;
        inner.tap_truncated = false;
    }
}
