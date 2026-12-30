//! The tap nodes: what the ring carries, where a loss shows, the reads that never wait and the
//! allocation gate.
//!
//! The binary installs `Counting`, so a block that allocates in `process` aborts the test.

use tutti_graph_contract::Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

mod audio;
mod event;
mod support;
