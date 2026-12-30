//! The gain nodes: the checks every node passes, the analytic gains, the ramps, the control inputs,
//! idle and the two float widths.
//!
//! The binary installs `Counting`, so the allocation check aborts on an allocation in `process`.

use tutti_graph_contract::Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

mod crossfade;
mod fade;
mod gain;
mod mix;
mod skip_write;
mod support;
mod vca;
