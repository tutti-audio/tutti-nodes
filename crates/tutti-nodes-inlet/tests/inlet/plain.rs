//! The plain inlet: the frames of the ring, bit for bit, and the silence and the losses when it
//! is short.

use crate::support::{RATE, Rig, mono, ramp};
use tutti_buffers::{ChannelCount, ChannelMap, Interleaved, Planes, PlanesBuf};
use tutti_nodes_inlet::{Inlet, PushError, WidthMismatch};
use tutti_units::{Losses, Samples};

#[test]
fn the_plain_inlet_passes_frames_bit_for_bit_in_the_order_written() {
    let (mut inlet, mut writer) = Inlet::<f32>::new(ChannelMap::STEREO, Samples::new(512), RATE);
    let mut rig = Rig::new(&mut inlet, 64);
    // Frame n is (n, -n - 0.5), each a value an f32 holds exactly.
    let frames: Vec<f32> = (0..300)
        .flat_map(|n| [n as f32, -(n as f32) - 0.5])
        .collect();
    writer
        .push(Interleaved::new(&frames, ChannelMap::STEREO.channels()).unwrap())
        .unwrap();
    let mut played = [Vec::new(), Vec::new()];
    for block in [64, 1, 17, 64, 64, 64, 26] {
        for (channel, plane) in rig.block(block).into_iter().enumerate() {
            played[channel].extend(plane);
        }
    }
    let left: Vec<f32> = (0..300).map(|n| n as f32).collect();
    let right: Vec<f32> = (0..300).map(|n| -(n as f32) - 0.5).collect();
    assert_eq!(played[0], left);
    assert_eq!(played[1], right);
    assert_eq!(writer.losses(), Losses::ZERO);
}

#[test]
fn planes_and_interleaved_pushes_write_the_same_frames() {
    let (mut inlet, mut writer) = Inlet::<f64>::new(ChannelMap::STEREO, Samples::new(64), RATE);
    let mut rig = Rig::new(&mut inlet, 8);
    let planes = [1.0, 2.0, 3.0, 10.0, 20.0, 30.0];
    writer
        .push_planes(Planes::new(&planes, ChannelMap::STEREO.channels()).unwrap())
        .unwrap();
    let out = rig.block(3);
    assert_eq!(out[0], [1.0, 2.0, 3.0]);
    assert_eq!(out[1], [10.0, 20.0, 30.0]);
}

#[test]
fn an_empty_ring_plays_silence_and_counts_every_missing_frame() {
    let (mut inlet, writer) = Inlet::<f32>::new(ChannelMap::STEREO, Samples::new(64), RATE);
    let mut rig = Rig::new(&mut inlet, 64);
    for plane in rig.block(64) {
        assert_eq!(plane, [0.0; 64]);
    }
    assert_eq!(writer.losses(), Losses::lost(64));
    rig.block(17);
    assert_eq!(writer.losses(), Losses::lost(81));
}

#[test]
fn a_short_ring_plays_what_it_has_then_silence_and_counts_exactly_the_rest() {
    let (mut inlet, mut writer) = Inlet::<f32>::new(ChannelMap::MONO, Samples::new(64), RATE);
    let mut rig = Rig::new(&mut inlet, 64);
    writer.push(mono(&ramp::<f32>(1, 40))).unwrap();
    let out = rig.block(64);
    assert_eq!(out[0][..40], ramp::<f32>(1, 40)[..]);
    assert_eq!(out[0][40..], [0.0; 24]);
    assert_eq!(writer.losses(), Losses::lost(24));
}

#[test]
fn a_full_ring_refuses_a_push_whole_and_returns_the_frames() {
    let (_inlet, mut writer) = Inlet::<f32>::new(ChannelMap::MONO, Samples::new(8), RATE);
    assert_eq!(writer.remaining_capacity(), Samples::new(8));
    let first = ramp::<f32>(0, 6);
    writer.push(mono(&first)).unwrap();
    assert_eq!(writer.remaining_capacity(), Samples::new(2));
    let second = ramp::<f32>(6, 3);
    match writer.push(mono(&second)) {
        Err(PushError::Full(back)) => assert_eq!(back.samples(), &second[..]),
        other => panic!("not refused as full: {other:?}"),
    }
    // Nothing of the refused push was written.
    assert_eq!(writer.remaining_capacity(), Samples::new(2));
    writer.push(mono(&ramp::<f32>(6, 2))).unwrap();
    assert_eq!(writer.remaining_capacity(), Samples::ZERO);
}

#[test]
fn a_push_after_the_node_is_dropped_comes_back_disconnected() {
    let (inlet, mut writer) = Inlet::<f32>::new(ChannelMap::MONO, Samples::new(8), RATE);
    drop(inlet);
    let frames = ramp::<f32>(0, 2);
    assert!(matches!(
        writer.push(mono(&frames)),
        Err(PushError::Disconnected(_))
    ));
}

/// A view of another width is refused by name with both widths; nothing is written or counted,
/// and the next push of the right width plays as if the bad one never happened.
#[test]
fn a_push_of_the_wrong_width_is_refused_by_name_and_changes_nothing() {
    let (mut inlet, mut writer) = Inlet::<f32>::new(ChannelMap::STEREO, Samples::new(16), RATE);
    let mut rig = Rig::new(&mut inlet, 8);
    let wrong = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
    let expected = WidthMismatch {
        inlet: ChannelCount::STEREO,
        view: ChannelCount::from(3),
    };
    let three = Interleaved::new(&wrong, ChannelCount::from(3)).unwrap();
    assert_eq!(writer.push(three).unwrap_err(), PushError::Width(expected));
    let planes = Planes::new(&wrong, ChannelCount::from(3)).unwrap();
    assert_eq!(
        writer.push_planes(planes).unwrap_err(),
        PushError::Width(expected)
    );
    let message = writer.push(mono(&wrong)).unwrap_err().to_string();
    assert!(message.contains('2') && message.contains('1'), "{message}");
    assert_eq!(writer.remaining_capacity(), Samples::new(16));
    assert_eq!(writer.losses(), Losses::ZERO);

    writer
        .push(Interleaved::new(&[1.0, -1.0, 2.0, -2.0], ChannelCount::STEREO).unwrap())
        .unwrap();
    let out = rig.block(2);
    assert_eq!(out[0], [1.0, 2.0]);
    assert_eq!(out[1], [-1.0, -2.0]);
    assert_eq!(writer.losses(), Losses::ZERO);
}

/// The accepted count is the frames of every push that wrote, of both views, whatever the width; a
/// refused push adds none.
#[test]
fn the_writer_counts_the_frames_it_accepted() {
    let (_node, mut writer) = Inlet::<f32>::new(ChannelMap::STEREO, Samples::new(10), RATE);
    assert_eq!(writer.accepted(), 0);
    let samples = [0.0f32; 12];
    let six = Interleaved::new(&samples, ChannelCount::STEREO).unwrap();
    writer.push(six).unwrap();
    assert_eq!(writer.accepted(), 6);
    assert!(writer.push(six).is_err(), "there is room for 4 frames");
    assert_eq!(writer.accepted(), 6);
    let planes = PlanesBuf::<f32>::zero(ChannelCount::STEREO, Samples::new(4));
    writer.push_planes(planes.as_planes()).unwrap();
    assert_eq!(writer.accepted(), 10);
}
