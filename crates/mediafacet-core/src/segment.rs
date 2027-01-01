//! Identities and half-open intervals on a source track.

use crate::TimelineError;
use crate::time::MediaTime;
use std::num::NonZeroU64;

macro_rules! identifier {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub struct $name(NonZeroU64);

        impl $name {
            pub fn new(value: u64) -> Result<Self, TimelineError> {
                NonZeroU64::new(value)
                    .map(Self)
                    .ok_or(TimelineError::ZeroId)
            }

            pub fn get(self) -> u64 {
                self.0.get()
            }
        }
    };
}

identifier!(SourceId);
identifier!(TrackId);
identifier!(SegmentId);
identifier!(AnchorId);
identifier!(Generation);

impl Generation {
    /// A counter must never wrap and make old feedback current again.
    pub fn next(self) -> Result<Self, TimelineError> {
        Self::new(self.get().checked_add(1).ok_or(TimelineError::Overflow)?)
    }
}

/// A track ID is local to a source. None means unknown duration, even at EOF.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Track {
    pub source: SourceId,
    pub id: TrackId,
    pub duration: Option<MediaTime>,
}

impl Track {
    /// The endpoint is a valid cursor, but is outside the last segment.
    pub(crate) fn check_position(self, time: MediaTime) -> Result<(), TimelineError> {
        if self.duration.is_some_and(|end| time > end) {
            return Err(TimelineError::OutOfBounds);
        }
        Ok(())
    }
}

/// An interval [start, end) with an optional opaque host anchor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Segment {
    pub id: SegmentId,
    pub anchor: Option<AnchorId>,
    track: Track,
    start: MediaTime,
    end: MediaTime,
}

impl Segment {
    pub fn new(
        id: SegmentId,
        track: Track,
        start: MediaTime,
        end: MediaTime,
    ) -> Result<Self, TimelineError> {
        match start.cmp(&end) {
            std::cmp::Ordering::Equal => return Err(TimelineError::EmptySegment),
            std::cmp::Ordering::Greater => return Err(TimelineError::ReversedSegment),
            std::cmp::Ordering::Less => {}
        }
        track.check_position(end)?;
        Ok(Self {
            id,
            track,
            start,
            end,
            anchor: None,
        })
    }

    pub fn track(&self) -> Track {
        self.track
    }

    pub fn start(&self) -> MediaTime {
        self.start
    }

    pub fn end(&self) -> MediaTime {
        self.end
    }

    pub fn contains(&self, position: MediaTime) -> bool {
        self.start <= position && position < self.end
    }
}
