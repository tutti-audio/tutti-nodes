//! The replies of the instrument to Universal System Exclusive messages, on its event output.

use crate::support::{instrument, sysex};
use tutti_buffers::MaxBlock;
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, RenderMode};
use tutti_nodes_instrument::{Instrument, REPLIES_PER_BLOCK};
use tutti_ump::{Message, Ump};
use tutti_units::{Frame, Losses, SampleRate, Samples};

use crate::support::{Level, One, rules};

/// The Device ID a node has unless it is given another, `00`.
const DEVICE: u8 = 0;

/// The frames of each call, the rig's largest block.
fn block() -> usize {
    RenderConfig::default().max_block().get()
}

/// The events the node gives in each of `calls` calls of the rig's largest block, `block()`
/// frames, given `events`
/// (their offsets counted from frame 0).
fn given(
    node: &mut Instrument<Level, One>,
    events: &[Timed<Ump>],
    calls: usize,
) -> Vec<Vec<(usize, Ump)>> {
    given_in_blocks(node, events, block(), calls)
}

/// [`given`] with `block` frames as the largest block.
fn given_in_blocks(
    node: &mut Instrument<Level, One>,
    events: &[Timed<Ump>],
    block: usize,
    calls: usize,
) -> Vec<Vec<(usize, Ump)>> {
    let max_block = MaxBlock::new(Samples::new(block)).unwrap();
    let config = RenderConfig::new(SampleRate::HZ_48000, max_block, RenderMode::Offline);
    let mut rig = NodeRig::<f32>::prepare(node, config).unwrap();
    let [input] = rig.declaration().event_inputs().indices().unwrap();
    let [output] = rig.declaration().event_outputs().indices().unwrap();
    let frames = Samples::new(block);
    (0..calls)
        .map(|call| {
            let start = call * block;
            let slots = rig.event_input_mut(input);
            slots.clear();
            let mut block_events = slots.events_mut(frames);
            for event in events {
                let at = event.offset.get();
                if (start..start + block).contains(&at) {
                    let offset = Samples::new(at - start);
                    block_events.push(Timed::new(offset, event.value)).unwrap();
                }
            }
            let output_frame =
                OutputFrame::new(Frame::new(start as u64), Alignment::ZERO, Arrival::ZERO);
            rig.run(frames, output_frame).unwrap();
            assert_eq!(rig.refused_events(), 0, "a packet past the port's rate");
            rig.event_output(output)
                .events(frames)
                .iter()
                .map(|event| (event.offset.get(), *event.value))
                .collect()
        })
        .collect()
}

/// The System Exclusive payloads that `packets` carry, each with the offset of its packets.
fn payloads(packets: &[(usize, Ump)]) -> Vec<(usize, Vec<u8>)> {
    let mut out: Vec<(usize, Vec<u8>)> = Vec::new();
    let mut open = false;
    for &(offset, ump) in packets {
        let Ok(Message::SysEx7(_, packet)) = ump.decode() else {
            panic!("not SysEx7: {ump:?}");
        };
        if !open {
            out.push((offset, Vec::new()));
        }
        open = !matches!(
            packet.form(),
            tutti_ump::Form::Complete | tutti_ump::Form::End
        );
        let message = out.last_mut().unwrap();
        assert_eq!(message.0, offset, "a reply's packets are at one frame");
        message.1.extend_from_slice(packet.bytes());
    }
    assert!(!open, "a reply was sent in part");
    out
}

/// A Bulk Tuning Dump Request of `program` to `device`, at `frame` (MIDI Tuning Updated
/// Specification p.2: `F0 7E <device> 08 00 tt F7`).
fn request(frame: u64, device: u8, program: u8) -> Vec<Timed<Ump>> {
    sysex(frame, &[0xF0, 0x7E, device, 0x08, 0x00, program, 0xF7])
}

/// The dump of a program nothing was stored in (`F0 7E <device> 08 01 tt <name> [xx yy zz]*128
/// chksum F7`): equal temperament, so key `k`'s word is `k 00 00`, a blank name, and the XOR of
/// every byte after `F0` up to the checksum. The device ID is the node's own.
fn equal_temperament_dump(device: u8, program: u8) -> Vec<u8> {
    dump(vec![0x7E, device, 0x08, 0x01, program])
}

/// [`equal_temperament_dump`] after `header`.
fn dump(header: Vec<u8>) -> Vec<u8> {
    let mut bytes = header;
    bytes.extend([b' '; 16]);
    for key in 0..128 {
        bytes.extend([key, 0, 0]);
    }
    bytes.push(bytes.iter().fold(0, |sum, byte| sum ^ byte) & 0x7F);
    bytes
}

#[test]
fn a_dump_request_is_answered_at_its_frame() {
    let (mut node, controls) = Instrument::new(rules(4), One, Level::default());
    let got = given(&mut node, &request(100, 0x7F, 5), 2);
    assert_eq!(
        payloads(&got[0]),
        [(100, equal_temperament_dump(DEVICE, 5))]
    );
    assert!(got[1].is_empty(), "one reply for one request");
    assert_eq!(controls.readings.unsent_replies.get(), Losses::ZERO);
}

#[test]
fn a_dump_request_to_another_device_is_not_answered() {
    let mut node = instrument(4);
    let got = given(&mut node, &request(0, DEVICE + 1, 0), 1);
    assert!(got[0].is_empty(), "{:?}", got[0].len());
}

#[test]
fn a_reply_past_the_replies_a_block_takes_is_counted_and_not_sent_in_part() {
    let (mut node, controls) = Instrument::new(rules(4), One, Level::default());
    // One request more than a block takes, then one a largest block after the first.
    let mut events: Vec<_> = (0..=REPLIES_PER_BLOCK as u64)
        .flat_map(|k| request(10 + k, 0x7F, k as u8))
        .collect();
    events.extend(request(10 + block() as u64, 0x7F, 9));
    let got = given(&mut node, &events, 2);
    let programs: Vec<u8> = payloads(&got[0]).iter().map(|(_, dump)| dump[4]).collect();
    assert_eq!(programs, [0, 1, 2, 3]);
    assert_eq!(payloads(&got[1]).len(), 1, "room again a block later");
    assert_eq!(controls.readings.unsent_replies.get(), Losses::refused(1));
}

/// The form with a bank (`F0 7E <device> 08 03 bb tt F7`) is answered with `08 04 bb tt`, the
/// longest reply, 407 bytes.
#[test]
fn a_dump_request_with_a_bank_is_answered_whole() {
    let mut node = instrument(4);
    let request = sysex(7, &[0xF0, 0x7E, 0x7F, 0x08, 0x03, 0, 2, 0xF7]);
    let got = given(&mut node, &request, 1);
    let expected = dump(vec![0x7E, DEVICE, 0x08, 0x04, 0, 2]);
    assert_eq!(expected.len(), 407);
    assert_eq!(payloads(&got[0]), [(7, expected)]);
}

/// A port's rate is per largest block whatever that block is, so a reply goes out whole in the
/// call of its request even when it has more packets than the block has frames.
#[test]
fn a_reply_goes_out_whole_in_a_block_of_fewer_frames_than_it_has_packets() {
    let (mut node, controls) = Instrument::new(rules(4), One, Level::default());
    let got = given_in_blocks(&mut node, &request(3, 0x7F, 0), 16, 3);
    assert_eq!(got[0].len(), 68);
    assert_eq!(payloads(&got[0]), [(3, equal_temperament_dump(DEVICE, 0))]);
    assert!(got[1].is_empty() && got[2].is_empty());
    assert_eq!(controls.readings.unsent_replies.get(), Losses::ZERO);
}

/// The limit is over any span of a largest block, so it holds across two calls: the port's rate
/// is over the same spans.
#[test]
fn the_replies_of_a_block_are_counted_across_the_calls_it_lies_in() {
    let (mut node, controls) = Instrument::new(rules(4), One, Level::default());
    let span = block() as u64;
    let mut events: Vec<_> = (0..REPLIES_PER_BLOCK as u64)
        .flat_map(|k| request(span - 8 + k, 0x7F, k as u8))
        .collect();
    events.extend(request(span + 8, 0x7F, 8));
    events.extend(request(2 * span - 8, 0x7F, 9));
    let got = given(&mut node, &events, 2);
    let programs: Vec<u8> = payloads(&got[1]).iter().map(|(_, dump)| dump[4]).collect();
    assert_eq!(programs, [9]);
    assert_eq!(controls.readings.unsent_replies.get(), Losses::refused(1));
}
