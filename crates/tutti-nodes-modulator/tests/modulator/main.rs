//! The modulator nodes: the checks every node passes, the figures of each (the gain of a tremolo at
//! the crest and the trough of its wave, the equal-power gains of an auto-pan, the sum and the
//! difference frequencies of a ring modulator, the shift and the image of a frequency shifter),
//! the control inputs, idle and the two float widths.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod auto_pan;
mod ring;
mod shifter;
mod skip_write;
mod support;
mod sync;
mod transport_rate;
mod tremolo;
