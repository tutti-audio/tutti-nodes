#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod channel_map;
mod events;
mod filter;
mod notes;
mod published;
mod readings;
mod to_midi1;
mod to_midi2;
mod transpose;
mod velocity;

/// The notes a node keeps at once unless it is made with another capacity.
pub const NOTES: usize = 128;

pub use channel_map::{ChannelMap, ChannelMapControls};
pub use filter::{MidiFilter, MidiFilterControls};
pub use readings::NoteReadings;
pub use to_midi1::{ToMidi1, ToMidi1Readings};
pub use to_midi2::ToMidi2;
pub use transpose::{Transpose, TransposeControls};
pub use velocity::{VelocityCurve, VelocityCurveControls};

/// The cell a setting that is no number is published through.
pub use arc_lend::Publisher;
/// The settings of the nodes, from the effects they adapt.
pub use tutti_midi_effects::{Exponent, Kind, Pass, Routes, Set, VelocityLaw};
/// How [`ToMidi1`] writes the smallest and the largest values.
pub use tutti_ump::translation::Translation;
