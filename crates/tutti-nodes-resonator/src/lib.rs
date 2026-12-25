#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-resonator needs native 64-bit atomics: it is a graph node, whose \
     controls and readings cross threads. There is no pure form of a node: the signal \
     processing without the graph is in the tutti-dsp crates."
);

mod formant;
mod modal;
mod runner;

pub use formant::{FormantFilter, FormantFilterControls, Voice, Vowel};
pub use modal::{ModalResonator, ModalResonatorControls};
pub use runner::{GRID, MAX_DECAY};
pub use tutti_dsp_synthesis::{MAX_MODES, Mode, ModeCount, Modes};
