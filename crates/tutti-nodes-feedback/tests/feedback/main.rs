//! The feedback pair: the delay, the order of the halves, two threads, the losses, the refusal of a
//! short delay, the allocation gate, and loops in a real graph on one and on many participants.
//!
//! The binary installs `Counting`, so a call of either half that allocates or frees aborts.

use tutti_graph_contract::Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

mod graph;
mod pair;
mod support;
