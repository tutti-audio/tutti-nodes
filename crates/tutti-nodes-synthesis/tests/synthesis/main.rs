//! The synthesis nodes: each against the stream its figures give, its controls and the checks
//! every source passes.
//!
//! The binary installs `Counting`, so the allocation check aborts on an allocation in `process`.

use tutti_graph_contract::Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

mod contract;
mod controls;
mod streams;
mod support;
