//! The dependency-free core of MediaFacet.

pub mod clock;
pub mod segment;
pub mod time;

/// Validation failures for source time, timeline identity and clock updates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimelineError {
    Negative,
    ZeroNumerator,
    ZeroDenominator,
    Overflow,
    ZeroId,
    EmptySegment,
    ReversedSegment,
    OutOfBounds,
    WrongTrack,
    StaleGeneration,
    Frozen,
    OutOfOrder,
    NotSubmitted,
}

impl std::fmt::Display for TimelineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Negative => "negative source time or frame count",
            Self::ZeroNumerator => "time base numerator must be positive",
            Self::ZeroDenominator => "time base denominator must be positive",
            Self::Overflow => "timeline value exceeds its representable range",
            Self::ZeroId => "zero identifier or generation",
            Self::EmptySegment => "segment endpoints are equal",
            Self::ReversedSegment => "segment ends before its start",
            Self::OutOfBounds => "position exceeds the known track duration",
            Self::WrongTrack => "report belongs to another track or source",
            Self::StaleGeneration => "report generation does not match the clock",
            Self::Frozen => "clock is paused or out of data",
            Self::OutOfOrder => "report regresses or exceeds upstream progress",
            Self::NotSubmitted => "no frames submitted since anchoring",
        })
    }
}

impl std::error::Error for TimelineError {}

/// Version of this build, inherited from the workspace manifest.
///
/// ```
/// assert_eq!(mediafacet_core::VERSION, env!("CARGO_PKG_VERSION"));
/// ```
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::VERSION;

    #[test]
    fn version_matches_cargo_components() {
        let mut expected = format!(
            "{}.{}.{}",
            env!("CARGO_PKG_VERSION_MAJOR"),
            env!("CARGO_PKG_VERSION_MINOR"),
            env!("CARGO_PKG_VERSION_PATCH"),
        );
        let pre = env!("CARGO_PKG_VERSION_PRE");
        if !pre.is_empty() {
            expected.push('-');
            expected.push_str(pre);
        }
        assert_eq!(VERSION, expected);
    }
}
