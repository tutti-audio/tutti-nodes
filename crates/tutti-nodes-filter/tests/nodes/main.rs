//! The filter nodes beside the state-variable filter: the checks every node passes, the analytic
//! response of each at its stated point, the control inputs, idle and the two float widths.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

#[path = "../common/mod.rs"]
mod common;
mod cut;
mod diode;
mod ladder;
mod sallen_key;
