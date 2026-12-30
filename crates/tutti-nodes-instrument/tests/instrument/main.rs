//! The instrument node: the figures of its output, and the contract.

use tutti_graph_contract::Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

mod contract;
mod destinations;
mod effects;
mod fed;
mod host;
mod keys;
mod level;
mod lfo;
mod replies;
mod sound;
mod strip;
mod subtractive;
mod support;
mod synth;
mod tuning;
mod vibrato;
mod voice;
