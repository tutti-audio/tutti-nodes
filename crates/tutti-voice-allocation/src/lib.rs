//! Decides what a synthesizer or sampler does with each note, before it makes any sound.
//!
//! Instruments are played with MIDI messages. A *note* has a *note number* (which key: 60 is
//! middle C) and a *velocity* (how hard the key was struck), and it arrives on one of 16
//! *channels*. Each message can travel as a *Universal MIDI Packet* (UMP): one to four 32-bit
//! words.
//!
//! An instrument can only make so many sounds at once. Each sound being made is a *voice*. This
//! crate reads the messages and answers with commands: start a voice, let it go, cut it off,
//! move its pitch. Your instrument keeps the voices and makes the sound.
//!
//! # Examples
//!
//! A packet comes in, and the allocator says which voice to start:
//!
//! ```
//! use tutti_midi1::{MidiChannel, channel_voice::NoteNumber};
//! use tutti_ump::midi2::{ChannelVoice, Velocity};
//! use tutti_ump::{Group, Message, Ump};
//! use tutti_voice_allocation::{
//!     DeviceId, Input, InputReader, Patch, Strike, VoiceAllocator, VoiceCommand, VoiceConfig,
//!     VoiceSpec,
//! };
//!
//! // Your instrument says which voices a note starts: here, one.
//! struct OneVoice;
//! impl Patch for OneVoice {
//!     fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
//!         spec(VoiceSpec { group: None, scope: 0, tag: 0 });
//!     }
//! }
//!
//! let mut reader = InputReader::new(Group::MIN, DeviceId::DEFAULT);
//! let mut allocator = VoiceAllocator::new(VoiceConfig::default());
//!
//! // A packet that says: middle C was pressed.
//! let middle_c = NoteNumber::new(60).unwrap();
//! let note_on = ChannelVoice::note_on(middle_c, Velocity::CENTER);
//! let packet = Ump::from(Message::midi2(MidiChannel::MIN, note_on));
//!
//! let Some(Input::Midi2(channel, message)) = reader.read(packet) else { unreachable!() };
//! // The closure says how loud each voice is. There is none yet.
//! let commands = allocator.receive(channel, message, &OneVoice, |_| None);
//! let [VoiceCommand::Start { key, .. }] = *commands else { unreachable!() };
//! assert_eq!(key, middle_c);
//! ```
//!
//! # What do you need?
//!
//! - **To decide what to do with each note**, use [`VoiceAllocator`].
//! - **To have your voices kept for you**, use a [`VoiceTable`] and implement [`NoteVoice`].
//! - **To choose how your instrument behaves** (polyphony, mono, stealing), use a
//!   [`VoiceConfig`].
//! - **To choose the sounds of a note**, implement [`Patch`].
//! - **To read packets**, use an [`InputReader`].
//! - **To follow a device that goes quiet**, use
//!   [`receive_active_sensing`](VoiceAllocator::receive_active_sensing), with a [`FrameClock`]
//!   for the times.
//!
//! # What it understands
//!
//! Besides notes it reads the pedals, the other controllers, the registered parameters, MIDI
//! 2.0's per-note controllers, the MIDI Tuning Standard and the standard System Exclusive
//! messages of General MIDI 2. In an *MPE zone*, where each note has a channel of its own, each
//! note is told its own pitch, pressure and third dimension.
//!
//! Where MIDI 1.0 says nothing, the crate chooses, and the choice is a setting:
//! [`Retrigger`] for a key struck again, [`Steal`] for when every voice is busy, and [`Mode`]
//! for one-note instruments.
//!
//! # Crate features
//!
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`VoiceConfig`] and the
//!   settings in it. It does not need `std`.
//!
//! The crate is `no_std` with `alloc`, and nothing allocates after an allocator or table is made.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

mod edge;
mod note_id;
mod phase;
mod table;
mod voicing;

pub use edge::{FrameClock, Input, InputReader};
pub use note_id::NoteId;
pub use phase::Phase;
pub use table::{NoteStart, NoteVoice, VoiceTable};
pub use tutti_general_midi::channel::Role;
pub use tutti_general_midi::controller_destination_setting::{ControlChange, Ranges, Routing};
pub use tutti_general_midi::key_based_instrument_control::Controls;
pub use tutti_general_midi::mpe::Scope;
pub use tutti_general_midi::receiver::Program;
pub use tutti_general_midi::{chorus, reverb};
pub use tutti_midi1::Instant;
pub use tutti_midi1::holds::{Holds, Release};
pub use tutti_mpe::{Layout, Zones};
pub use tutti_ump::controller_state::ControllerState;
pub use tutti_ump::midi2::Bank;
pub use tutti_ump::per_note::NoteControl;
pub use tutti_universal_sysex::device_control::master::Master;
pub use tutti_universal_sysex::tuning::{Capacity, Count, NoSuchTuning};
pub use tutti_universal_sysex::{Addressed, DeviceId};
pub use voicing::{
    Glide, Mode, Order, Patch, Response, Retrigger, Steal, Strike, VoiceAllocator, VoiceCommand,
    VoiceConfig, VoiceId, VoiceSpec,
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

// An instrument moves its allocator to the thread that renders.
const _: () = {
    const fn shared_between_threads<T: Send + Sync>() {}
    shared_between_threads::<VoiceAllocator>();
};
