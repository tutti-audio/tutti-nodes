//! The resonator nodes: each against what it should ring at, and the checks every node
//! passes.
//!
//! The binary installs `Counting`, so the allocation check aborts on an allocation in `process`.

use tutti_graph_contract::Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

mod contract;
mod formant;
mod modal;
mod support;
