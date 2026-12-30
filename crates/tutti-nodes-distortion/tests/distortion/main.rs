//! The distortion nodes: the checks every node passes, the transfer of each at points known from
//! its model, the oversampler's aliasing and latency, the control inputs, idle and the two float
//! widths.
//!
//! The binary installs `Counting`, so the allocation check aborts on an allocation in `process`.

use tutti_graph_contract::Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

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
