//! The instrument node: the figures of its output, and the contract.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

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
