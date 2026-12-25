//! The delay nodes: the checks every node passes, the figures of each (an impulse at the delay in
//! frames, the amplitude of each echo, the read position of a swept delay, the notches of a
//! phaser), the control inputs, idle and the two float widths.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod feedback;
mod phaser;
mod skip_write;
mod song;
mod support;
mod swept;
mod sync;
mod transport_rate;
mod vibrato;
