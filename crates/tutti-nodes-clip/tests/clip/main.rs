//! The tests of the clip node. The audio of every test is a ramp, or another signal the test
//! computes, so what a frame reads is checked against a figure worked out here.

#[global_allocator]
static ALLOC: tutti_graph_contract::Counting = tutti_graph_contract::Counting;

#[cfg(feature = "fft")]
mod blocks;
mod checked;
mod clip_test_setup;
mod controls;
mod drive;
mod extremes;
mod fades;
mod graph;
mod locate;
mod not_loaded;
mod offline;
mod pins;
mod placement;
mod player;
mod prepared;
mod queued;
mod ready;
mod record;
mod refusals;
mod series;
mod sinc;
mod sleeps;
mod splices;
mod streamed;
#[cfg(feature = "fft")]
mod stretched;
#[cfg(feature = "fft")]
mod stretched_streamed;
