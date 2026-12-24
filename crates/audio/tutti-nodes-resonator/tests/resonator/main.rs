//! The resonator and string nodes: each against what it should ring at, and the checks every node
//! passes.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod contract;
mod flute;
mod formant;
mod modal;
mod piano;
mod string;
mod support;
mod tail;
mod wind;
