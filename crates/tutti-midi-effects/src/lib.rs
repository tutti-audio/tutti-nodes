#![doc = include_str!("../README.md")]
//!
//! # Items
//!
//! - [`Transpose`]: every note moved by a number of semitones, its settings a
//!   [`Transposition`].
//! - [`ChannelMap`]: Groups and channels moved, by a table of [`Routes`].
//! - [`MidiFilter`]: the Groups, channels, kinds of message ([`Kind`]) and keys a [`Pass`]
//!   keeps.
//! - [`VelocityLaw`]: what the velocity of each Note On becomes, an [`Exponent`] among its laws.
//! - [`NoteEffect`]: what such an effect is: a ledger and the map that is its settings.
//! - [`NoteLedger`] and [`NoteMap`]: what every effect that moves notes is built on. The map says
//!   where a channel and a note go; the ledger remembers where each sounding note went.
//! - [`Counts`]: what an effect refused, dropped or had to send late.
//! - [`SentNotes`]: the notes a stream passed on as it is has sounding, to end them by.
//! - [`Scheduler`]: events to come, by frame, for an effect that sends them later.
//! - [`Arpeggiator`] and [`NoteRepeat`]: the keys that are down played one by one, or all again, at
//!   the steps of a [`StepClock`], free or on the grid of a
//!   [`Transport`](tutti_timeline::Transport).
//! - [`MidiDelay`]: each note again at an interval, weaker each time.
//! - [`ClockOut`]: MIDI Beat Clock, Start, Stop, Continue and Song Position Pointer of a transport.
//! - [`MtcOut`]: MIDI Time Code of a transport.
//! - [`ClipPlayer`]: the events of a [`ClipTimeline`], placed in beats, played under a transport.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

mod arpeggiator;
mod channel_map;
mod chase;
mod clip;
mod clip_player;
mod clock_out;
mod delay;
mod delay_clock;
mod effect;
mod filter;
mod index;
mod keys;
mod ledger;
mod mtc_out;
mod pedals;
mod reading;
mod repeat;
mod schedule;
mod sent;
mod step;
mod stepper;
mod transpose;
mod velocity;

pub use arpeggiator::{ArpSettings, Arpeggiator, MAX_OCTAVES, Pattern};
pub use channel_map::{ChannelMap, Routes};
pub use clip::{ClipTimeline, ClipTimelineError};
pub use clip_player::ClipPlayer;
pub use clock_out::{ClockCounts, ClockOut};
pub use delay::{DelaySettings, DelayTiming, MAX_REPEATS, MidiDelay};
pub use effect::NoteEffect;
pub use filter::{Kind, MidiFilter, Pass};
pub use ledger::{Counts, NoteLedger, NoteMap};
pub use mtc_out::{MtcCounts, MtcOut};
pub use repeat::{NoteRepeat, RepeatSettings};
pub use schedule::{Scheduler, SchedulerFull};
pub use sent::SentNotes;
pub use step::{MIN_STEP, Step, StepClock, StepTiming};
pub use transpose::{Transpose, Transposition};
/// The set of Groups, channels or kinds a [`Pass`] names.
pub use tutti_midi_file;
pub use tutti_midi_set::Set;
/// The playback state a synced effect reads.
pub use tutti_timeline;
/// The Universal messages an effect reads and sends, a time code among them
/// ([`mtc::TimeCode`](tutti_universal_sysex::mtc::TimeCode)).
pub use tutti_universal_sysex;
/// The room for tuning programs of the receiver a [`ClipPlayer`] reads its clip with.
pub use tutti_universal_sysex::tuning::{Capacity, Count};
pub use velocity::{Exponent, VelocityLaw};

// A node moves its effect to the thread that renders.
const _: () = {
    const fn shared_between_threads<T: Send + Sync>() {}
    shared_between_threads::<Transpose>();
    shared_between_threads::<ChannelMap>();
    shared_between_threads::<MidiFilter>();
    shared_between_threads::<VelocityLaw>();
    shared_between_threads::<Arpeggiator>();
    shared_between_threads::<NoteRepeat>();
    shared_between_threads::<MidiDelay>();
    shared_between_threads::<ClockOut>();
    shared_between_threads::<MtcOut>();
    shared_between_threads::<ClipTimeline>();
    shared_between_threads::<ClipPlayer>();
};
