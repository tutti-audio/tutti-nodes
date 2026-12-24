//! The reverb nodes: the checks every node passes, the figures of each (the first frame of the
//! response, the decay time by Schroeder backward integration, the width as a correlation, the
//! taps of the early reflections, the decorrelation), the control inputs, idle and the two float
//! widths.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

#[cfg(feature = "fft")]
mod cells;
#[cfg(feature = "fft")]
mod convolution;
mod decorrelator;
mod early;
mod fdn;
mod freeverb;
mod plate;
#[cfg(feature = "fft")]
mod shimmer;
mod skip_write;
mod spring;
mod support;
