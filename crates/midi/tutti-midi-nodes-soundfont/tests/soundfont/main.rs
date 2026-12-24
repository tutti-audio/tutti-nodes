//! The SoundFont instrument: the preset a program selects, what a bank built in code sounds, and
//! the checks of `tutti-nodes-contract`.

mod contract;
mod mapping;
mod support;
mod voice;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;
