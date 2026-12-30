//! The SFZ instrument node: what its events sound, in figures worked from the file's opcodes,
//! and the contract. Every block of a [`support::Rig`] is rendered under `allocates_nothing`.

use tutti_graph_contract::Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

mod clones;
mod contract;
mod controllers;
mod effects;
mod events;
mod files;
mod inputs;
mod jumps;
mod mpe;
mod notes;
mod outputs;
mod polyphony;
mod streamed;
mod support;
mod tuning;
