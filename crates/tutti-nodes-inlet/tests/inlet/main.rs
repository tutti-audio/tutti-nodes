//! The inlet nodes: the plain inlet's bit-exact path and its losses, the following inlet's
//! loop against its analytic response, the controller's model, the events' placement and their writers, what the
//! node refuses when it is prepared and the checks every node passes.
//!
//! A producer's clock is a count of frames pushed per block, so no test reads a clock. The binary
//! installs `AllocDisabler`, so the allocation checks abort on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod contract;
mod controller;
mod events;
mod follow;
mod plain;
mod position;
mod prepare;
mod support;
mod writers;
