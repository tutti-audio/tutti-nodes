//! The factors of a note's level that every voice here shares.

use tutti_ump::midi2::Velocity;
use tutti_units::RoundFrom;

/// The gain of `velocity`, its square over the whole scale's.
pub(crate) fn velocity_gain(velocity: Velocity) -> f64 {
    let velocity = tutti_units::Velocity::round_from(velocity).get();
    velocity * velocity
}

/// The gain of an amplitude LFO at `wave`, from -1 to 1: whole at the top of the wave, and less
/// `depth` at its bottom.
pub(crate) fn tremolo_gain(depth: f64, wave: f64) -> f64 {
    1.0 - depth * (1.0 - wave) / 2.0
}
