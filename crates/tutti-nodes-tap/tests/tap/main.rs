//! The tap nodes: what the ring carries, where a loss shows, the reads that never wait and the
//! allocation gate.
//!
//! The binary installs `AllocDisabler`, so a block that allocates in `process` aborts the test.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod audio;
mod event;
mod support;
