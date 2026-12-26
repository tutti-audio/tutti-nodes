#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-nodes-midi needs native 64-bit atomics: it is a graph node, whose \
     controls and counts cross threads. The pure forms are tutti-midi-effects and the \
     machines of tutti-midi-spec."
);

mod arpeggiator;
mod channel_map;
mod clip_player;
mod clock;
mod clock_out;
mod events;
mod filter;
mod midi_delay;
mod mtc_out;
mod note_repeat;
mod notes;
mod readings;
mod sent;
mod stepped;
mod to_midi1;
mod to_midi2;
mod transpose;
mod velocity;

/// The notes a node keeps at once unless it is made with another capacity.
pub const NOTES: usize = 128;

/// The keys an [`Arpeggiator`] or a [`NoteRepeat`] keeps unless it is made with another
/// capacity.
pub const KEY_CAPACITY: usize = 32;

/// The events a [`ClipPlayer`] declares for each largest block unless it is made with another
/// number.
pub const CLIP_EVENTS: u32 = 1024;

pub use arpeggiator::{Arpeggiator, ArpeggiatorControls, ArpeggiatorReadings};
pub use channel_map::{ChannelMap, ChannelMapControls};
pub use clip_player::{ClipPlayer, ClipPlayerControls, ClipPlayerReadings};
pub use clock::{IntervalControl, StepControl};
pub use clock_out::{ClockOut, ClockOutReadings};
pub use filter::{MidiFilter, MidiFilterControls};
pub use midi_delay::{ECHO_EVENTS, MidiDelay, MidiDelayControls, MidiDelayReadings};
pub use mtc_out::{MtcOut, MtcOutReadings};
pub use note_repeat::{NoteRepeat, NoteRepeatControls, NoteRepeatReadings};
pub use readings::NoteReadings;
pub use to_midi1::{ToMidi1, ToMidi1Readings};
pub use to_midi2::{ToMidi2, ToMidi2Readings};
pub use transpose::{Transpose, TransposeControls};
pub use velocity::{VelocityCurve, VelocityCurveControls, VelocityCurveReadings};

/// The cell a setting that is no number is published through.
pub use arc_lend::Publisher;
/// The playback state the synced nodes read, which the app publishes.
pub use tutti_midi_effects::tutti_midi_file;
/// The time code an [`MtcOut`] starts from, among the Universal messages.
pub use tutti_midi_effects::tutti_universal_sysex;
/// The settings of the nodes, from the effects they adapt.
pub use tutti_midi_effects::{
    ArpSettings, Capacity, ClipTimeline, ClipTimelineError, Count, Exponent, Kind, MAX_OCTAVES,
    MAX_REPEATS, MIN_STEP, Pass, Pattern, Routes, Set, VelocityLaw,
};
/// Why `prepare` refuses a synced node's transport.
pub use tutti_nodes_control::{TransportRateError, TransportSource};
pub use tutti_timeline;
/// How [`ToMidi1`] writes the smallest and the largest values.
pub use tutti_ump::translation::Translation;
