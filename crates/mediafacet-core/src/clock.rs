//! Deterministic presentation driven exclusively by source-position reports.

use crate::TimelineError;
use crate::segment::{Generation, Track};
use crate::time::{MediaTime, TimeBase, bound_playback_clock};

/// Capture at the producer when work starts. Return it unchanged with each report.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClockKey {
    pub track: Track,
    pub generation: Generation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClockState {
    Paused,
    Running,
    Underrun,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Confidence {
    Exact,
    Estimated,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Presentation {
    pub position: MediaTime,
    pub confidence: Confidence,
}

/// Each value is an absolute source cursor, never a queue size or elapsed time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Progress {
    Decoded(MediaTime),
    Queued(MediaTime),
    Submitted(MediaTime),
    /// Raw signed feedback may include an initial negative latency correction.
    Presented {
        ticks: i64,
        base: TimeBase,
        confidence: Confidence,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClockSnapshot {
    pub key: ClockKey,
    pub state: ClockState,
    pub anchor: MediaTime,
    pub decoded: MediaTime,
    pub queued: MediaTime,
    pub submitted: MediaTime,
    /// None until presentation feedback arrives for this generation.
    pub presented: Option<Presentation>,
}

impl ClockSnapshot {
    /// Display the requested anchor while awaiting the first presentation report.
    pub fn position(&self) -> MediaTime {
        self.presented.map_or(self.anchor, |p| p.position)
    }
}

/// A manually driven clock for headless tests. A new clock starts paused.
#[derive(Debug)]
pub struct FakeClock {
    current: ClockSnapshot,
}

impl FakeClock {
    pub fn new(key: ClockKey, anchor: MediaTime) -> Result<Self, TimelineError> {
        key.track.check_position(anchor)?;
        Ok(Self {
            current: ClockSnapshot {
                key,
                state: ClockState::Paused,
                anchor,
                decoded: anchor,
                queued: anchor,
                submitted: anchor,
                presented: None,
            },
        })
    }

    pub fn snapshot(&self) -> ClockSnapshot {
        self.current
    }

    pub fn set_state(&mut self, state: ClockState) {
        self.current.state = state;
    }

    /// Re-anchor all cursors together. Seeking never resumes a paused clock.
    pub fn seek(&mut self, target: MediaTime) -> Result<ClockKey, TimelineError> {
        let key = ClockKey {
            track: self.current.key.track,
            generation: self.current.key.generation.next()?,
        };
        let mut next = Self::new(key, target)?;
        next.set_state(self.current.state);
        *self = next;
        Ok(key)
    }

    /// Accept monotone updates in pipeline order. Rejected reports change nothing.
    pub fn report(&mut self, key: ClockKey, progress: Progress) -> Result<(), TimelineError> {
        let current = &mut self.current;
        if key.track != current.key.track {
            return Err(TimelineError::WrongTrack);
        }
        if key.generation != current.key.generation {
            return Err(TimelineError::StaleGeneration);
        }
        if current.state != ClockState::Running {
            return Err(TimelineError::Frozen);
        }

        match progress {
            Progress::Decoded(position) => {
                key.track.check_position(position)?;
                if position < current.decoded {
                    return Err(TimelineError::OutOfOrder);
                }
                current.decoded = position;
            }
            Progress::Queued(position) => {
                if position < current.queued || position > current.decoded {
                    return Err(TimelineError::OutOfOrder);
                }
                current.queued = position;
            }
            Progress::Submitted(position) => {
                if position < current.submitted || position > current.queued {
                    return Err(TimelineError::OutOfOrder);
                }
                current.submitted = position;
            }
            Progress::Presented {
                ticks,
                base,
                confidence,
            } => {
                if current.submitted == current.anchor {
                    return Err(TimelineError::NotSubmitted);
                }
                let position = bound_playback_clock(ticks, base, key.track.duration);
                if position < current.position() || position > current.submitted {
                    return Err(TimelineError::OutOfOrder);
                }
                current.presented = Some(Presentation {
                    position,
                    confidence,
                });
            }
        }
        Ok(())
    }
}
