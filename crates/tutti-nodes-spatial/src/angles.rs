//! The bearings and heights the controls of a placed source or a turned field read.

use core::ops::RangeInclusive;
use tutti_units::{Azimuth, Direction, Elevation};

/// The bearings a control keeps to: a turn either way, wrapped to -180 up to 180 where it is
/// used, so a control input that sweeps the bearing past the back does not stop at it.
pub(crate) fn bearings() -> RangeInclusive<Azimuth> {
    Azimuth::new(-360.0)..=Azimuth::new(360.0)
}

/// The direction of a bearing and a height in degrees: the bearing wrapped, the height clamped.
pub(crate) fn direction(azimuth: f64, elevation: f64) -> Direction {
    Direction::new(Azimuth::new(azimuth).wrap(), Elevation::clamped(elevation))
}
