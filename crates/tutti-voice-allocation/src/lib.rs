#![doc = include_str!("../README.md")]
//!
//! # Items
//!
//! What a note-driven instrument decides before it makes sound, as one pure
//! step.
//!
//! [`VoiceAllocator::receive`] reads one channel voice message and the voices that now
//! exist and returns the [`VoiceCommand`]s the instrument must carry out: start a
//! voice (taking over another's slot when none is free), release one, cut one,
//! move a channel's pitch. It renders no audio, owns no voice and allocates
//! nothing after [`VoiceAllocator::new`]. What differs between instruments is a value
//! of [`VoiceConfig`] and a [`Patch`]; the logic is the same for all of them. The
//! instrument keeps its voices and its render, and does what the commands say.
//!
//! - [`VoiceAllocator`]: the note logic. Read it top to bottom; it is one file.
//! - [`VoiceConfig`]: the declared differences ([`Mode`], [`Retrigger`], [`Steal`],
//!   the polyphony).
//! - [`Patch`]: what a note becomes, told its [`Strike`]: key, velocity, program, bank and
//!   role.
//! - The General MIDI 2 readings an instrument applies itself:
//!   [`VoiceAllocator::program`], [`reverb`](VoiceAllocator::reverb),
//!   [`chorus`](VoiceAllocator::chorus),
//!   [`controller_destinations`](VoiceAllocator::controller_destinations),
//!   [`key_controls`](VoiceAllocator::key_controls) and [`key_pan`](VoiceAllocator::key_pan).
//! - [`ControllerState`]: what a channel has been told apart from its notes (the
//!   continuous controllers at the resolution their messages carried, pressure,
//!   the wheel and tuning, the Modulation Depth Range), one for each channel, read
//!   from [`VoiceAllocator::channel`]. Legato, portamento and Portamento Control are
//!   the note logic's and reach the instrument as a [`Glide`] on a [`VoiceCommand`].
//! - [`VoiceAllocator::apply_universal`]: the Universal System Exclusive messages an
//!   instrument reads (Master Volume and Balance, Master Fine and Coarse
//!   Tuning, General MIDI System On, Level 2 System On and Off, and the MIDI Tuning
//!   Standard, whose dump requests it answers with a [`Response::reply`]), read by
//!   [`Reader`](tutti_universal_sysex::universal::Reader) at the
//!   instrument's edge; [`VoiceAllocator::master`] is the levels they set. The MIDI Tuning Standard
//!   rides the same door: the tuning programs ([`Capacity`]), RPN 3 and 4 and
//!   Scale/Octave Tuning reach a voice as the key's tuning (`VoiceCommand::Start`'s `tune`,
//!   [`VoiceCommand::Tune`]).
//! - [`VoiceAllocator::set_layout`], [`Zones`] and [`Scope`]: MPE zones, whose
//!   notes are each told their pitch, pressure and third dimension.
//! - [`VoiceAllocator::on_timeout`]: Active Sensing, over the caller's [`Instant`]s.
//! - [`VoiceTable`]: the voices an instrument sounds ([`NoteVoice`]), in the slots
//!   the allocator decides, with its commands carried out in order.
//! - [`InputReader`] and [`FrameClock`]: the edge of an event input, which tells an instrument
//!   which packets are its Group's and what each is, and the time of a frame for Active Sensing.
//! - [`Holds`]: the note gate (key, sustain, sostenuto) of
//!   [`VoiceAllocator::holds`].
//! - [`Phase`]: what keeps a voice open.
//! - [`NoteId`]: the id a strike takes, which the channel note receiver
//!   ([`tutti_general_midi::mpe::Receiver`]) knows its note, per-note values and
//!   key tuning by.
//! - [`Role`]: whether a channel is a Melody or a Rhythm Channel
//!   ([`VoiceAllocator::role`]).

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
pub use tutti_universal_sysex::DeviceId;
pub use tutti_universal_sysex::device_control::master::Master;
pub use tutti_universal_sysex::tuning::{Capacity, Count, NoSuchTuning};
pub use voicing::{
    Glide, Mode, Order, Patch, Response, Retrigger, Steal, Strike, VoiceAllocator, VoiceCommand,
    VoiceConfig, VoiceId, VoiceSpec,
};

// An instrument moves its allocator to the thread that renders.
const _: () = {
    const fn shared_between_threads<T: Send + Sync>() {}
    shared_between_threads::<VoiceAllocator>();
};
