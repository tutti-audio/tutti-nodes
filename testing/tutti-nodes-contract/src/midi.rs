//! What a test of a node driven by MIDI needs beside the checks: the packets the node is given,
//! and its outputs read as one stream each.
//!
//! The checks already drive event inputs ([`Instance::with_events`]). What this module adds to
//! them is that a receiver was told to run before a removal is checked for stopping it.

use crate::measure::{rendered as play, script};
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_contract::{Calls, Instance, Release, Shape, Source, removal_ends_what_it_started};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, Node, OutputFrame, RenderConfig};
use tutti_ump::midi1::U7;
use tutti_ump::midi1::channel_voice::{self, NoteNumber};
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi1::system::{Common, Message as System, RealTime};
use tutti_ump::midi2::{Attribute, BendValue, ChannelVoice, ControlValue, Velocity};
use tutti_ump::{Address, Form, Group, Message, Ump, sysex7};
use tutti_units::{Frame, Samples};
use tutti_universal_sysex::sample_dump::{self, Handshake, HandshakeFlag};
use tutti_universal_sysex::universal::NonRealTime;
use tutti_universal_sysex::{Addressed, Recipient, Universal};

/// The audio ports of a node that reads events only.
pub const EVENTS_ONLY: Shape = Shape::new(0, 0);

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
    let rendered = play(
        instance,
        EVENTS_ONLY,
        RenderConfig::default(),
        &steps,
        Calls::EveryBlock,
    )
    .blocks;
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

/// What the node `make` builds sends in the two blocks a removal check plays before its first edit.
fn sent_before_a_removal(make: &impl Fn() -> Box<dyn Node<f32>>) -> Vec<Ump> {
    let mut node = make();
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).expect("the node prepares");
    let [output] = rig
        .declaration()
        .event_outputs()
        .indices()
        .expect("one event output");
    let block = crate::RELEASE_BLOCK;
    let mut sent = Vec::new();
    for at in [0, block as u64] {
        let place = OutputFrame::new(
            Frame::new(at),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        rig.run(Samples::new(block), place).expect("the node runs");
        let slots = rig.event_output(output);
        sent.extend(
            slots
                .events(Samples::new(block))
                .iter()
                .map(|event| *event.value),
        );
    }
    sent
}

/// Asserts that the node `make` builds has told its receivers to play, and that a removed wire of
/// it, and the node when removed, send them Stop after `blocks` blocks.
///
/// # Panics
///
/// When it has not, or does not.
pub fn stops_what_it_started(make: impl Fn() -> Box<dyn Node<f32>>, blocks: usize) {
    let rolling = sent_before_a_removal(&make)
        .iter()
        .rev()
        .find_map(|packet| match packet.decode() {
            Ok(Message::System(_, System::RealTime(RealTime::Start | RealTime::Continue))) => {
                Some(true)
            }
            Ok(Message::System(_, System::RealTime(RealTime::Stop))) => Some(false),
            _ => None,
        });
    assert_eq!(rolling, Some(true), "the receivers were never told to play");
    let stop = Message::System(Group::MIN, System::RealTime(RealTime::Stop)).into();
    removal_ends_what_it_started(make, &Release::Last(stop), blocks)
        .unwrap_or_else(|failure| panic!("{failure}"));
}

/// Asserts that the node `make` builds sends time that runs, and that a removed wire of it, and
/// the node when removed, send a NAK after `blocks` blocks.
///
/// # Panics
///
/// When it does not.
pub fn naks_the_time_it_sent(make: impl Fn() -> Box<dyn Node<f32>>, blocks: usize) {
    let running = sent_before_a_removal(&make).iter().any(|packet| {
        matches!(
            packet.decode(),
            Ok(Message::System(_, System::Common(Common::QuarterFrame(_))))
        )
    });
    assert!(running, "no time code ran");
    removal_ends_what_it_started(make, &Release::Last(nak()), blocks)
        .unwrap_or_else(|failure| panic!("{failure}"));
}

/// The NAK to all devices with packet number 0.
fn nak() -> Ump {
    let nak = Handshake {
        flag: HandshakeFlag::Nak,
        packet: U7::MIN,
    };
    let message = Addressed {
        device_id: Recipient::AllCall,
        message: Universal::NonRealTime(NonRealTime::SampleDump(sample_dump::Message::Handshake(
            nak,
        ))),
    };
    let payload = message.payload();
    let mut packets = sysex7::Packets::from_part(Group::MIN, payload.as_slice(), Form::Complete);
    packets.next().expect("four bytes are one packet")
}
