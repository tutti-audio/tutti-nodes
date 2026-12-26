//! The nodes of this crate: the contract, what each gives in a graph, and the translations.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod clip_player;
mod clock_out;
mod contract;
mod graph;
mod mtc_out;
mod rate;
mod release;
mod settings;
mod support;
mod time;
mod translation;
mod transport_rate;
