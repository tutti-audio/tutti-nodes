//! A control's reading of its cell and input and the signal it gives a runner, the reading of a choice at analytic
//! points, a setting from its two sides, the handing of a value to each processor, the grid, the record of the values a design was made for and a transport's place on its grid.
#![cfg(not(loom))]

mod choice;
mod commit;
mod control;
mod designed_values;
mod grid;
mod handoff;
mod host;
mod latency_model;
mod modulation;
mod places;
mod ports;
mod run;
mod setting;
mod song_lock;
mod transport;
mod transport_publisher;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;
