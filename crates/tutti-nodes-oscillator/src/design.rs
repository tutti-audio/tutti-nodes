//! The design of a minBLEP table.

use core::num::NonZeroUsize;
use tutti_dsp_fir::{FirError, min_blep_step};
use tutti_dsp_oscillator::{MinBlepError, MinBlepTable};

/// The error of [`design_min_blep_table`].
#[derive(Clone, Copy, Debug, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum MinBlepDesignError {
    /// The filter design failed.
    ///
    /// Either `crossings` is too small for the filter to fit, or the filter would be longer than
    /// the conversion accepts.
    #[error(transparent)]
    Step(#[from] FirError),
    /// The designed step was refused by the table.
    #[error(transparent)]
    Table(#[from] MinBlepError),
}

/// Builds the table that [`Oscillator::with_min_blep`](crate::Oscillator::with_min_blep) smooths
/// its jumps with.
///
/// `oversampling` is the number of table entries to each sample. `crossings` sets the length: the
/// table spans `2 * crossings + 1` samples, and a longer one is more exact. The constants
/// `MIN_BLEP_OVERSAMPLING` and `MIN_BLEP_CROSSINGS` of `tutti-dsp-fir` are a good pair, that of
/// figure 4 of E. Brandt, "Hard Sync Without Aliasing", ICMC 2001.
///
/// It allocates and takes a long time: call it while setting up, and share the table in an
/// [`Arc`](std::sync::Arc). The step is the minimum-phase band-limited step of
/// `tutti_dsp_fir::min_blep_step`.
///
/// # Errors
///
/// Returns [`MinBlepDesignError::Step`] if the filter cannot be designed, and
/// [`MinBlepDesignError::Table`] if the table refuses the step.
///
/// # Examples
///
/// ```
/// use tutti_dsp_fir::{MIN_BLEP_CROSSINGS, MIN_BLEP_OVERSAMPLING};
/// use tutti_nodes_oscillator::design_min_blep_table;
///
/// let table = design_min_blep_table(MIN_BLEP_OVERSAMPLING, MIN_BLEP_CROSSINGS)?;
/// assert_eq!(table.span(), 2 * MIN_BLEP_CROSSINGS.get() + 1);
/// # Ok::<(), tutti_nodes_oscillator::MinBlepDesignError>(())
/// ```
pub fn design_min_blep_table(
    oversampling: NonZeroUsize,
    crossings: NonZeroUsize,
) -> Result<MinBlepTable, MinBlepDesignError> {
    let step = min_blep_step(oversampling, crossings)?;
    Ok(MinBlepTable::new(&step, oversampling)?)
}
