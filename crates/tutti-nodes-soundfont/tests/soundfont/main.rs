//! The SoundFont instrument: the preset a program selects, what a bank built in code sounds, and
//! the checks of `tutti-nodes-contract`.

mod banks;
mod config;
mod contract;
mod destinations;
mod mapping;
#[cfg(feature = "sf3")]
mod sf3;
mod sound_controllers;
mod streamed;
mod support;
mod voice;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;
