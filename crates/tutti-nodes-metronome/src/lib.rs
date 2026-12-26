//! A metronome node: a click on each beat of a published transport's meter.
#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-metronome needs native 64-bit atomics: it is a graph node, whose \
     controls and readings cross threads. There is no pure form of a node: the signal \
     processing without the graph is in the tutti-dsp crates."
);

mod beats;
mod count_in;
mod metronome;

pub use count_in::CountIn;
pub use metronome::{Metronome, MetronomeControls};

/// The cell a metronome reads its transport from.
pub use arc_lend::Publisher;
/// The tones and lengths of the two clicks.
pub use tutti_dsp_synthesis::{ClickControls, ClickTone};
/// Why `prepare` refuses a synced node's transport.
pub use tutti_nodes_control::{TransportRateError, TransportReadings, TransportSource};
/// The playback state a metronome reads.
pub use tutti_timeline;
