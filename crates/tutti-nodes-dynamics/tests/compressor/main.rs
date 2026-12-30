//! The compressor node: the checks every node passes, the steady gain reduction of its curve, the
//! gain a key drives, the control inputs, the same bits at every block length and idle.
//!
//! The binary installs `Counting`, so the allocation check aborts on an allocation in `process`.

use tutti_graph_contract::Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

mod contract;
mod cut;
mod figures;
mod idle;
mod key;
mod key_filter;
mod modulation;
mod support;
