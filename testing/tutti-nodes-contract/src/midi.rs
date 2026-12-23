//! What a test of a node driven by MIDI needs beside the checks: the packets the node is given,
//! and its outputs read as one stream each.
//!
//! The checks already drive event inputs ([`Instance::with_events`]), so this module adds no check.

use crate::{Instance, Shape, Source, render, script};
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_node::RenderConfig;
use tutti_ump::midi1::channel_voice::{self, NoteNumber};
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi2::{Attribute, BendValue, ChannelVoice, ControlValue, Velocity};
use tutti_ump::{Address, Message, Ump};
use tutti_units::Samples;

/// The audio ports of a node that reads events only.
pub const EVENTS_ONLY: Shape = Shape {
    signals: 0,
    controls: 0,
};

/// `event` at `frame` of the script.
#[must_use]
pub fn timed(frame: u64, event: Ump) -> Timed<Ump> {
    let frame = usize::try_from(frame).unwrap_or(usize::MAX);
    Timed::new(Samples::new(frame), event)
}

/// The packet of a MIDI 2.0 channel voice message to `address`.
#[must_use]
pub fn midi2_ump(address: Address, message: ChannelVoice) -> Ump {
    Message::Midi2ChannelVoice(address, message).into()
}

/// The packet of a MIDI 1.0 channel voice message to `address`.
#[must_use]
pub fn midi1_ump(address: Address, message: channel_voice::Message) -> Ump {
    Message::midi1(address, message).into()
}

/// The first channel of the first Group, which the messages below are sent to.
#[must_use]
pub fn first_address() -> Address {
    Address::from(tutti_ump::midi1::MidiChannel::MIN)
}

/// The Note Number `key`.
///
/// # Panics
///
/// When `key` is past 127.
#[must_use]
pub fn note_number(key: u8) -> NoteNumber {
    NoteNumber::new(key).expect("a Note Number is at most 127")
}

/// A MIDI 2.0 Note On of `key` at the 16-bit `velocity`.
#[must_use]
pub fn note_on(note: u8, velocity: u16) -> ChannelVoice {
    ChannelVoice::NoteOn {
        note: note_number(note),
        velocity: Velocity::new(velocity),
        attribute: Attribute::NoAttributeData,
    }
}

/// A MIDI 2.0 Note Off of `key`.
#[must_use]
pub fn note_off(note: u8) -> ChannelVoice {
    ChannelVoice::NoteOff {
        note: note_number(note),
        velocity: Velocity::CENTER,
        attribute: Attribute::NoAttributeData,
    }
}

/// A MIDI 2.0 Control Change of controller `number` at the 32-bit `value`.
///
/// # Panics
///
/// When `number` is past 127.
#[must_use]
pub fn control_change(number: u8, value: u32) -> ChannelVoice {
    ChannelVoice::ControlChange {
        controller: ControllerNumber::new(number).expect("a controller number is at most 127"),
        value: ControlValue::new(value),
    }
}

/// A MIDI 2.0 Pitch Bend at the 32-bit `value`, the centre being `0x8000_0000`.
#[must_use]
pub fn pitch_bend(value: u32) -> ChannelVoice {
    ChannelVoice::PitchBend(BendValue::new(value))
}

/// The outputs of a node that reads events only, over `blocks` blocks of `block` frames with every
/// block called: one stream for each output port, mono outputs assumed, `ports` of them.
///
/// # Panics
///
/// When the node panics, or does not have `ports` mono outputs.
#[must_use]
pub fn outputs<F: Float>(
    instance: Instance<F>,
    ports: usize,
    block: usize,
    blocks: usize,
) -> Vec<Vec<f64>> {
    let steps = script(blocks, block, Source::Silence, Source::Silence);
    let rendered = render(instance, EVENTS_ONLY, RenderConfig::default(), &steps);
    let mut streams = vec![Vec::with_capacity(block * blocks); ports];
    for planes in rendered {
        assert_eq!(
            planes.len(),
            ports * block,
            "the node does not have {ports} mono outputs"
        );
        for (stream, plane) in streams.iter_mut().zip(planes.chunks(block)) {
            stream.extend_from_slice(plane);
        }
    }
    streams
}
