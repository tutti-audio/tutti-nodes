//! The compressor node: the checks every node passes, the steady gain reduction of its curve, the
//! gain a key drives, the control inputs, the same bits at every block length and idle.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod contract;
mod cut;
mod figures;
mod idle;
mod key;
mod key_filter;
mod modulation;
mod support;
