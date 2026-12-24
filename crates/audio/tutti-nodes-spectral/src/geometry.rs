//! The transform geometry of a node.

use tutti_dsp_stft::{ColaGeometry, HopSize, StftError, StftGeometry, WindowLength};
use tutti_units::SampleRate;

/// The geometry of a window and a hop at `rate`, if a synthesis over it returns its input.
pub(crate) fn cola(
    rate: SampleRate,
    window: WindowLength,
    hop: HopSize,
) -> Result<ColaGeometry, StftError> {
    ColaGeometry::try_from(StftGeometry::new(rate, window, hop))
}
