//! The distortion nodes: the checks every node passes, the transfer of each at points known from
//! its model, the oversampler's aliasing and latency, the control inputs, idle and the two float
//! widths.
//!
//! The binary installs `AllocDisabler`, so the allocation check aborts on an allocation in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod circuits;
mod contract;
mod counts;
mod crusher;
mod idle;
mod oversampling;
mod quantizer;
mod skip_write;
mod support;
mod waveshaper;
