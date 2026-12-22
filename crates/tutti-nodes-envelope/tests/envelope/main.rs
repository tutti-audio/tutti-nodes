//! The envelope node: its edges and stages at their frames, its controls, idle and the checks every
//! node passes.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod contract;
mod shape;
mod support;
