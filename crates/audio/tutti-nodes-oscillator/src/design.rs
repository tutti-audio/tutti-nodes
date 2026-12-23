//! The design of a minBLEP table.

use core::num::NonZeroUsize;
use tutti_dsp_fir::{FirError, min_blep_step};
use tutti_dsp_oscillator::{MinBlepError, MinBlepTable};

/// What [`design_min_blep_table`] refuses.
#[derive(Clone, Copy, Debug, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum MinBlepDesignError {
    /// The filter design refuses the step: too few `crossings` for its transition to fit, or a
    /// filter longer than the conversion takes.
    #[error(transparent)]
    Step(#[from] FirError),
    /// The table refuses the step that was designed.
    #[error(transparent)]
    Table(#[from] MinBlepError),
}

/// The table of a [`MinBlepOscillator`](crate::MinBlepOscillator): the minimum-phase band-limited
/// step of `tutti_dsp_fir::min_blep_step`, `oversampling` entries to the sample, over
/// `crossings` zero crossings on each side of the windowed sinc it is made from. The table spans
/// `2 * crossings + 1` samples. Brandt's figure 4 uses an oversampling of 64 and 16 crossings.
///
/// It allocates and runs large transforms: call it when the app sets up, and share the table
/// through an [`Arc`](std::sync::Arc).
///
/// # Example
///
/// ```
/// use core::num::NonZeroUsize;
/// use tutti_nodes_oscillator::design_min_blep_table;
///
/// let (oversampling, crossings) = (NonZeroUsize::new(64).unwrap(), NonZeroUsize::new(16).unwrap());
/// let table = design_min_blep_table(oversampling, crossings)?;
/// assert_eq!(table.span(), 33);
/// # Ok::<(), tutti_nodes_oscillator::MinBlepDesignError>(())
/// ```
///
/// # Errors
///
/// A [`MinBlepDesignError`] when the filter design or the table refuses.
pub fn design_min_blep_table(
    oversampling: NonZeroUsize,
    crossings: NonZeroUsize,
) -> Result<MinBlepTable, MinBlepDesignError> {
    let step = min_blep_step(oversampling, crossings)?;
    Ok(MinBlepTable::new(&step, oversampling)?)
}
