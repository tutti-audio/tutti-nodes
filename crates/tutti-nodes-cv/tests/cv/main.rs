//! The nodes of this crate: the figures of their signals, and the contract.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod contract;
mod controllers_to_cv;
mod note_to_cv;
mod poly_to_cv;
mod support;
mod system;
