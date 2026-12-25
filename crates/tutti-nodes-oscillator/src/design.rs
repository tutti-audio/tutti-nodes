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
/// `2 * crossings + 1` samples. `tutti_dsp_fir::MIN_BLEP_OVERSAMPLING` and
/// `tutti_dsp_fir::MIN_BLEP_CROSSINGS` are the pair of Brandt's figure 4.
///
/// It allocates and runs large transforms: call it when the app sets up, and share the table
/// through an [`Arc`](std::sync::Arc).
///
/// # Example
///
/// ```
/// use tutti_dsp_fir::{MIN_BLEP_CROSSINGS, MIN_BLEP_OVERSAMPLING};
/// use tutti_nodes_oscillator::design_min_blep_table;
///
/// let table = design_min_blep_table(MIN_BLEP_OVERSAMPLING, MIN_BLEP_CROSSINGS)?;
/// assert_eq!(table.span(), 2 * MIN_BLEP_CROSSINGS.get() + 1);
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
