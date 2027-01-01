//! Integer source time. Convert absolute positions, not a succession of rounded deltas.

use crate::TimelineError;
use std::cmp::Ordering;
use std::num::NonZeroU32;

/// Seconds per tick. For example, one frame at 44.1 kHz is 1/44100 second.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimeBase {
    numerator: NonZeroU32,
    denominator: NonZeroU32,
}

impl TimeBase {
    pub fn new(numerator: u32, denominator: u32) -> Result<Self, TimelineError> {
        Ok(Self {
            numerator: NonZeroU32::new(numerator).ok_or(TimelineError::ZeroNumerator)?,
            denominator: NonZeroU32::new(denominator).ok_or(TimelineError::ZeroDenominator)?,
        })
    }

    pub fn from_rate(ticks_per_second: u32) -> Result<Self, TimelineError> {
        Self::new(1, ticks_per_second)
    }

    pub fn ratio(self) -> (u32, u32) {
        (self.numerator.get(), self.denominator.get())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rounding {
    Floor,
    Ceil,
    /// Halfway cases round toward the later tick.
    Nearest,
}

/// A nonnegative number of complete sample frames, independent of channel count.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct FrameCount(i64);

impl FrameCount {
    pub fn new(frames: i64) -> Result<Self, TimelineError> {
        if frames < 0 {
            return Err(TimelineError::Negative);
        }
        Ok(Self(frames))
    }

    pub fn get(self) -> i64 {
        self.0
    }

    pub fn checked_add(self, other: Self) -> Result<Self, TimelineError> {
        self.0
            .checked_add(other.0)
            .map(Self)
            .ok_or(TimelineError::Overflow)
    }

    pub fn at_rate(self, frames_per_second: u32) -> Result<MediaTime, TimelineError> {
        MediaTime::new(self.0, TimeBase::from_rate(frames_per_second)?)
    }
}

/// A nonnegative source position or duration. Equality and order compare exact time.
#[derive(Clone, Copy, Debug, Eq)]
pub struct MediaTime {
    ticks: i64,
    base: TimeBase,
}

impl MediaTime {
    pub fn new(ticks: i64, base: TimeBase) -> Result<Self, TimelineError> {
        if ticks < 0 {
            return Err(TimelineError::Negative);
        }
        Ok(Self { ticks, base })
    }

    pub fn ticks(self) -> i64 {
        self.ticks
    }

    pub fn base(self) -> TimeBase {
        self.base
    }

    // Each cross-product has at most 63 + 32 + 32 bits, even before cancellation.
    fn scaled_numerator(self, other: TimeBase) -> i128 {
        i128::from(self.ticks)
            * i128::from(self.base.numerator.get())
            * i128::from(other.denominator.get())
    }

    pub fn rescale(self, target: TimeBase, rounding: Rounding) -> Result<Self, TimelineError> {
        let numerator = self.scaled_numerator(target);
        let denominator =
            i128::from(self.base.denominator.get()) * i128::from(target.numerator.get());
        let remainder = numerator % denominator;
        let round_up = match rounding {
            Rounding::Floor => false,
            Rounding::Ceil => remainder != 0,
            Rounding::Nearest => remainder * 2 >= denominator,
        };
        let ticks = numerator / denominator + i128::from(round_up);
        Self::new(
            i64::try_from(ticks).map_err(|_| TimelineError::Overflow)?,
            target,
        )
    }

    pub fn to_frames(self, rate: u32, rounding: Rounding) -> Result<FrameCount, TimelineError> {
        let time = self.rescale(TimeBase::from_rate(rate)?, rounding)?;
        FrameCount::new(time.ticks)
    }
}

impl Ord for MediaTime {
    fn cmp(&self, other: &Self) -> Ordering {
        self.scaled_numerator(other.base)
            .cmp(&other.scaled_numerator(self.base))
    }
}

impl PartialOrd for MediaTime {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for MediaTime {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

// Adapted from Sonic853/TTPlayer 672790f47ef6803ca4298307530e37f1ca2ca88c,
// include/ttplayer/audio/playback_clock.h:7-13, BoundPlaybackClock.
// Copyright (c) 2026 Sonic853. MIT, see LICENSES/TTPlayer-MIT.txt.
pub(crate) fn bound_playback_clock(
    ticks: i64,
    base: TimeBase,
    duration: Option<MediaTime>,
) -> MediaTime {
    let position = MediaTime {
        ticks: ticks.max(0),
        base,
    };
    duration.map_or(position, |end| position.min(end))
}
