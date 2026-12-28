//! The effects over hand-built packets, with no graph. Every call of an effect goes through
//! [`common::Out`], which makes it under the allocation gate.

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

mod chase;
mod clip_file;
mod clip_player;
mod clock_out;
mod common;
mod delay;
mod midi_clip;
mod mtc_out;
mod player;
mod route;
mod schedule;
mod sent;
mod steps;
mod transpose;
mod velocity;
