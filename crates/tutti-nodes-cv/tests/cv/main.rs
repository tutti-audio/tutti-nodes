//! The nodes of this crate: the figures of their signals, and the contract.

use tutti_graph_contract::Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

mod contract;
mod controllers_to_cv;
mod note_to_cv;
mod poly_to_cv;
mod support;
mod system;
