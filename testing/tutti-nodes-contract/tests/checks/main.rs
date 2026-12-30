//! The helpers of this crate, and the sink checks of the two taps. The checks of the contract are
//! tested where they are, in `tutti-graph-contract`.

mod glide_through_rest;
mod midi;
mod rest;
mod taps;
mod waking;

use tutti_graph_contract::Counting;

#[global_allocator]
static ALLOCATOR: Counting = Counting;
