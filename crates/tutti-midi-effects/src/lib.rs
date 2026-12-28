//! MIDI effects without an audio graph: give them packets, read the packets that come out.
//!
//! MIDI messages say what a player did: which key, how hard, when it came up. Here they travel as
//! *Universal MIDI Packets*, one to four 32-bit words ([`Ump`](tutti_ump::Ump)). A *note* has a
//! *number* (60 is middle C), a *velocity* (how hard it was struck) and a *channel* (one of 16).
//!
//! # Examples
//!
//! A transposer moves a Note On up seven semitones:
//!
//! ```
//! use tutti_midi_effects::tutti_ump::Ump;
//! use tutti_midi_effects::{Transpose, Transposition};
//!
//! let mut transpose = Transpose::new(64, Transposition(7));
//! let mut out = Vec::new();
//! // A MIDI 1.0 Note On of note 60 (hex 3C) on the first channel.
//! transpose.receive(Ump::masked([0x2090_3C64, 0, 0, 0]), |packet| {
//!     out.push(packet);
//!     true
//! });
//! assert_eq!(out, [Ump::masked([0x2090_4364, 0, 0, 0])]); // note 67
//! ```
//!
//! # Which effect?
//!
//! To change what comes in, one packet at a time:
//!
//! - [`Transpose`]: move notes up or down.
//! - [`ChannelMap`]: move Groups and channels, by a table of [`Routes`].
//! - [`MidiFilter`]: keep what a [`Pass`] names, such as one hand of a split.
//! - [`VelocityLaw`]: make a keyboard feel heavier or lighter.
//!
//! To play in time, over spans of *frames* (sample times):
//!
//! - [`Arpeggiator`]: play the keys that are down one after another.
//! - [`NoteRepeat`]: strike them all again at each step.
//! - [`MidiDelay`]: echo each note, weaker each time.
//! - [`ClipPlayer`]: play a clip of a song.
//! - [`ClockOut`]: send the song's beat to other devices.
//! - [`MtcOut`]: send the song's time code.
//!
//! The timed effects read a [`Transport`](tutti_timeline::Transport) where they follow a song. A
//! *transport* is its play, stop and position.
//!
//! To build your own: [`NoteEffect`] with a [`NoteMap`], a [`StepClock`] and a [`Scheduler`],
//! over [`tutti_ump::sender`].
//!
//! # What every effect does
//!
//! An effect gives its output to a closure, `emit`, which returns whether it took the packet. So a
//! refusal is known at once: a refused Note Off is kept and sent later, and what is refused or
//! dropped is counted ([`Counts`]).
//!
//! A setting may change while a note sounds, and a Note Off still ends what its Note On started.
//! Messages about one note (pressure, per-note pitch bend and controllers) follow their note. Each
//! packet keeps its version of MIDI, 1.0 or 2.0.
//!
//! After an effect is made it does not allocate, so it can work on the audio thread. It makes no
//! sound and starts no thread.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
//!
//! # Crate features
//!
//! - `serde`: `Serialize` and `Deserialize` for the settings an app saves: [`ArpSettings`] and its
//!   [`Pattern`], [`DelaySettings`], [`RepeatSettings`], [`Routes`], [`Pass`] and its [`Kind`],
//!   [`Transposition`], [`VelocityLaw`] with its [`Exponent`], and [`MidiClipConfig`]. It turns on
//!   that of [`tutti_timeline`] and of [`tutti_universal_sysex`], whose [`Capacity`] and time code
//!   this crate takes. It enables no `std`. A [`ClipTimeline`] has none: notes are saved as a MIDI
//!   Clip File, by [`ClipTimeline::to_clip`].
//!
//! The crate is `no_std` with `alloc`. It also builds for `thumbv7em-none-eabihf`, a target with
//! no 64-bit atomics.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

mod arpeggiator;
mod channel_map;
mod chase;
mod clip;
mod clip_file;
mod clip_player;
mod clock_out;
mod delay;
mod delay_clock;
mod effect;
mod filter;
mod index;
mod keys;
mod midi_clip;
mod mtc_out;
mod reading;
mod repeat;
mod schedule;
mod step;
mod stepper;
mod transpose;
mod velocity;

pub use arpeggiator::{ArpSettings, Arpeggiator, MAX_OCTAVES, Pattern};
pub use channel_map::{ChannelMap, Routes};
pub use clip::{ClipTimeline, ClipTimelineError};
pub use clip_file::ClipFileError;
pub use clip_player::ClipPlayer;
pub use clock_out::{ClockCounts, ClockOut};
pub use delay::{DelaySettings, DelayTiming, MAX_REPEATS, MidiDelay};
pub use effect::NoteEffect;
pub use filter::{Kind, MidiFilter, Pass};
pub use midi_clip::{MidiClipConfig, MidiClipError};
pub use mtc_out::{MtcCounts, MtcOut};
pub use repeat::{NoteRepeat, RepeatSettings};
pub use schedule::{Scheduler, SchedulerFull};
pub use step::{MIN_STEP, Step, StepClock, StepTiming};
pub use transpose::{Transpose, Transposition};
/// The General MIDI receiver a [`ClipPlayer`] reads its clip with, for the modes it is given.
pub use tutti_general_midi;
/// Clips and MIDI files, whose timelines a [`ClipTimeline`] is made from.
pub use tutti_midi_file;
/// Sets of MIDI channels and other small values, re-exported.
pub use tutti_midi_set;
/// The set of Groups, channels or kinds a [`Pass`] names.
pub use tutti_midi_set::Set;
/// The MIDI channel, note and controller numbers this crate takes, re-exported.
pub use tutti_midi1;
/// The playback state a synced effect reads.
pub use tutti_timeline;
/// Universal MIDI Packets and the channel and note numbers in them, re-exported.
pub use tutti_ump;
/// How a [`NoteEffect`] is told where notes go, and what it counted.
pub use tutti_ump::sender::{Counts, NoteMap};
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;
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
    shared_between_threads::<MidiClipConfig>();
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
