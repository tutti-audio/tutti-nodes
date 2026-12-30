//! The spectral nodes: their latency and ring-out against the dsp's, what they do to signals
//! with known spectra, their settings, idle and the checks every node passes.
//!
//! The binary installs `Counting`, so the allocation check aborts on an allocation in `process`.

use tutti_graph_contract::Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

mod cross_synthesizer;
mod denoiser;
mod drive;
mod hpss;
mod pitch_shifter;
