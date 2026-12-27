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
//! use tutti_voice_allocation::tutti_midi1::{MidiChannel, channel_voice::NoteNumber};
//! use tutti_voice_allocation::tutti_ump::midi2::{ChannelVoice, Velocity};
//! use tutti_voice_allocation::tutti_ump::{Group, Message, Ump};
//! use tutti_voice_allocation::{
//!     DeviceId, Input, InputReader, Instant, Patch, ReadPacket, Strike, VoiceAllocator,
//!     VoiceCommand, VoiceConfig, VoiceSpec,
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
//! // The reader reads no clock: you give it the time the packet arrived.
//! let Some(ReadPacket { input: Input::Midi2(channel, message), .. }) =
//!     reader.read(packet, Instant::from_micros(0))
//! else {
//!     unreachable!()
//! };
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
//! - **To follow a device that goes quiet**, turn the voices off
//!   ([`turn_voices_off`](VoiceAllocator::turn_voices_off)) when the [`InputReader`] says the
//!   input timed out. A [`FrameClock`] makes its times from audio frames.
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
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_units`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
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
mod pitch;
mod table;
mod voicing;

pub use edge::{Input, InputReader, ReadPacket};
pub use note_id::NoteId;
pub use phase::Phase;
pub use pitch::VoicePitch;
pub use table::{NoteStart, NoteVoice, VoiceTable};
/// The General MIDI settings, such as programs and controllers, re-exported.
pub use tutti_general_midi;
pub use tutti_general_midi::channel::Role;
pub use tutti_general_midi::key_based_instrument_control::Controls;
pub use tutti_general_midi::mpe::Changes;
pub use tutti_general_midi::receiver::{Modes, Program};
pub use tutti_general_midi::{chorus, reverb};
pub use tutti_midi_receiver::ChannelSettings;
pub use tutti_midi_receiver::NoteControl;
/// Sets of MIDI channels and other small values, re-exported.
pub use tutti_midi_set;
/// The MIDI channel, note and controller numbers this crate takes, re-exported.
pub use tutti_midi1;
pub use tutti_midi1::holds::{Holds, Release};
pub use tutti_midi1::{FrameClock, Instant};
/// The zones and layouts of MIDI Polyphonic Expression, re-exported.
pub use tutti_mpe;
pub use tutti_mpe::{Layout, Zones};
/// Universal MIDI Packets and the channel and note numbers in them, re-exported.
pub use tutti_ump;
pub use tutti_ump::midi2::Bank;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;
/// MIDI device numbers and tunings, re-exported.
pub use tutti_universal_sysex;
pub use tutti_universal_sysex::controller_destination_setting::{ControlChange, Ranges, Routing};
pub use tutti_universal_sysex::device_control::master::Master;
pub use tutti_universal_sysex::tuning::{Capacity, Count, NoSuchTuning};
pub use tutti_universal_sysex::{Addressed, DeviceId};
pub use voicing::{
    Glide, Mode, Order, Patch, ReleasedOrder, Response, Retrigger, Steal, Strike, VoiceAllocator,
    VoiceCommand, VoiceConfig, VoiceId, VoiceSpec,
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

// An instrument moves its allocator to the thread that renders.
const _: () = {
    const fn shared_between_threads<T: Send + Sync>() {}
    shared_between_threads::<VoiceAllocator>();
};
