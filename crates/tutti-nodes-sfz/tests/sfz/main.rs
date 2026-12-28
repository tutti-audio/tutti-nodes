//! The SFZ instrument node: what its events sound, in figures worked from the file's opcodes,
//! and the contract. Every block of a [`support::Rig`] is rendered under `assert_no_alloc`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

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
