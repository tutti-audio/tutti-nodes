//! The synthesis nodes: each against the stream its figures give, its controls and the checks
//! every source passes.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod contract;
mod controls;
mod streams;
mod support;
