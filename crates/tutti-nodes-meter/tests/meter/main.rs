//! The meter nodes: the checks every node passes, the figures the standards give, the stamps of
//! the readings, the controls and the request that clears a meter.
//!
//! The binary installs `Counting`, so the allocation check aborts on an allocation in `process`.

use tutti_graph_contract::Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

mod contract;
mod level;
mod loudness;
mod reading;
mod stereo;
mod support;
mod true_peak;
