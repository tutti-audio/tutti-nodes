//! The nodes of this crate: the contract, what each gives in a graph, and the translations.

use tutti_graph_contract::Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

mod clock_out;
mod contract;
mod graph;
mod midi_clip;
mod mtc_out;
mod rate;
mod release;
mod settings;
mod support;
mod time;
mod translation;
mod transport_rate;
