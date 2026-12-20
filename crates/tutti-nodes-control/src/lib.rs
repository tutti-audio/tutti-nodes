#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod aimed;
mod control;
mod grid;
mod setting;

pub use aimed::Aimed;
pub use control::Control;
pub use grid::{Grid, GridCell, run_range};
pub use setting::Setting;

use tutti_units::Real;

/// How a control input moves a control: the value read off the input is an offset in the control's
/// own unit, applied to the value the app wrote.
///
/// A [`Control`] applies it for a node. An unwired input reads silence, which is the offset 0, and every
/// variant maps the offset 0 to the value itself, so a node never needs to know whether anything
/// is wired.
///
/// ```
/// use tutti_nodes_control::Offset;
///
/// // A cutoff of 1 kHz with a control input at +1 octave is 2 kHz.
/// assert_eq!(Offset::Octaves.apply(1_000.0, 1.0), 2_000.0);
/// // A mix of 0.25 with a control input at +0.5 is 0.75.
/// assert_eq!(Offset::Linear.apply(0.25, 0.5), 0.75);
/// // A gain of 0.5 with a control input at +20 dB is 5.
/// assert_eq!(Offset::Decibels.apply(0.5, 20.0), 5.0);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Offset {
    /// The offset is added to the value: `value + offset`. For a mix, a pan or a time.
    Linear,
    /// The offset is in octaves: `value * 2^offset`. For a frequency.
    Octaves,
    /// The offset is in decibels: `value * 10^(offset / 20)`. For a gain.
    Decibels,
}

impl Offset {
    /// The control's value moved by `offset`, in the unit of `value`.
    ///
    /// An offset that is not finite (NaN or an infinity) moves nothing, and neither does one whose
    /// result is not finite (an offset of 2000 octaves overflows): the result is `value`. The
    /// result is not clamped: the range a control may take is the node's.
    #[must_use]
    pub fn apply(self, value: f64, offset: f64) -> f64 {
        if !offset.is_finite() {
            return value;
        }
        let moved = match self {
            Self::Linear => value + offset,
            Self::Octaves => value * <f64 as Real>::exp2(offset),
            Self::Decibels => value * <f64 as Real>::powf(10.0, offset / 20.0),
        };
        if moved.is_finite() { moved } else { value }
    }
}
