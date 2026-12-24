//! The convolution nodes: the output against a direct convolution written here, the latency and the
//! tail against their closed forms, the refusals, the live swap of a response and the checks every
//! node passes.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.
#![cfg(not(loom))]

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod cells;
mod checks;
mod response;
mod skip_write;
mod support;
mod swap;
