//! The feedback pair: the delay, the order of the halves, two threads, the losses, the refusal of a
//! short delay, the allocation gate, and loops in a real graph on one and on many participants.
//!
//! The binary installs `AllocDisabler`, so a call of either half that allocates or frees aborts.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod graph;
mod pair;
mod support;
