//! A metronome node: a click on each beat of a published transport's meter.
#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod beats;
mod count_in;
mod metronome;

pub use count_in::CountIn;
pub use metronome::{Metronome, MetronomeControls};

/// The cell a metronome reads its transport from.
pub use arc_lend::Publisher;
/// The tones and lengths of the two clicks.
pub use tutti_dsp_synthesis::{ClickControls, ClickTone};
/// The playback state a metronome reads.
pub use tutti_timeline;
