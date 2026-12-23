//! The spatial nodes: the checks every node passes, the analytic figures of each (a pan law at a
//! stated position, mid/side, a width, a polarity, a distance and its air, VBAP gains, ambisonic
//! coefficients and rotations, a fold), the control inputs, idle and the two float widths.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod ambisonic_decoder;
mod ambisonic_encoder;
mod ambisonic_rotator;
mod distance;
mod first_call;
mod fold;
#[cfg(feature = "fft")]
mod hrtf;
mod mid_side;
mod panner;
mod polarity;
mod skip_write;
mod support;
mod vbap;
mod width;
