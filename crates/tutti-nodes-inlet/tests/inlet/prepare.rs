//! What an inlet refuses when it is prepared, and that it can be prepared again.

use crate::support::{RATE, Rig, config, mono, ramp, refusal};
use tutti_buffers::ChannelMap;
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_inlet::{EventInlet, FollowingInlet, Inlet, InletError};
use tutti_units::{Frame, SampleRate, Samples};

fn transport_losses() -> RenderConfig {
    RenderConfig::new(
        SampleRate::HZ_44100,
        config(64).max_block(),
        config(64).mode(),
    )
}

#[test]
fn a_graph_at_another_rate_is_refused_by_name_with_both_rates() {
    let (mut plain, _writer) = Inlet::<f32>::new(ChannelMap::MONO, Samples::new(64), RATE);
    let error = refusal(prepare_alone(&mut plain, &transport_losses()));
    assert_eq!(
        error,
        InletError::RateMismatch {
            inlet: RATE,
            graph: SampleRate::HZ_44100
        }
    );
    let text = error.to_string();
    assert!(text.contains("48000") && text.contains("44100"), "{text}");

    let (mut following, _writer, _readings) = FollowingInlet::<f32>::new(
        ChannelMap::MONO,
        Samples::new(4096),
        RATE,
        Samples::new(256),
    );
    assert_eq!(
        refusal(prepare_alone(&mut following, &transport_losses())),
        error
    );
}

/// The ring must hold the target 300, the resampler's delay of 32 and the input of a block of 64
/// at 1000 ppm over unity (64.064, so 65 frames, and the resampler's two frames of margin).
#[test]
fn a_ring_too_small_for_the_target_the_delay_and_a_block_is_refused_with_need_and_have() {
    let (mut inlet, _writer, _readings) =
        FollowingInlet::<f32>::new(ChannelMap::MONO, Samples::new(380), RATE, Samples::new(300));
    let InletError::RingTooSmall { need, have } = refusal(prepare_alone(&mut inlet, &config(64)))
    else {
        panic!("not refused as too small");
    };
    assert_eq!(have, Samples::new(380));
    let floor = 300 + 32 + 65;
    assert!(
        (floor..=floor + 4).contains(&need.get()),
        "the ring needs {} frames, the analytic figure is {floor}",
        need.get()
    );
    // A ring of exactly what was asked is accepted.
    let (mut fits, _writer, _readings) =
        FollowingInlet::<f32>::new(ChannelMap::MONO, need, RATE, Samples::new(300));
    assert!(prepare_alone(&mut fits, &config(64)).is_ok());
}

#[test]
fn the_error_text_names_need_and_have() {
    let error = InletError::RingTooSmall {
        need: Samples::new(500),
        have: Samples::new(400),
    };
    let text = error.to_string();
    assert!(text.contains("500") && text.contains("400"), "{text}");
}

/// Prepared, dropped, prepared again at another block size: the frames keep flowing from where
/// the ring was, and a prepare while a processor is alive is refused.
#[test]
fn a_node_prepares_again_once_its_processor_is_dropped_and_not_before() {
    let (mut inlet, mut writer) = Inlet::<f32>::new(ChannelMap::MONO, Samples::new(256), RATE);
    writer.push(mono(&ramp::<f32>(0, 100))).unwrap();
    let mut rig = Rig::new(&mut inlet, 32);
    assert_eq!(rig.block(32)[0], ramp::<f32>(0, 32));
    assert_eq!(
        refusal(prepare_alone(&mut inlet, &config(32))),
        InletError::AlreadyPrepared
    );
    drop(rig);
    let mut again = Rig::new(&mut inlet, 16);
    assert_eq!(again.block(16)[0], ramp::<f32>(32, 16));
    assert_eq!(again.block(16)[0], ramp::<f32>(48, 16));
}

#[test]
fn a_following_inlet_prepares_again_with_a_new_block_size() {
    let (mut inlet, mut writer, readings) = FollowingInlet::<f32>::new(
        ChannelMap::MONO,
        Samples::new(4096),
        RATE,
        Samples::new(256),
    );
    writer.push(mono(&ramp::<f32>(0, 2000))).unwrap();
    let mut rig = Rig::new(&mut inlet, 64);
    rig.block(64);
    assert_eq!(
        refusal(prepare_alone(&mut inlet, &config(64))),
        InletError::AlreadyPrepared
    );
    let before = readings.fill();
    drop(rig);
    let mut again = Rig::new(&mut inlet, 128);
    again.block(128);
    // The ring went on from where it was: the fill fell by about the frames the blocks read.
    assert!(
        readings.fill() < before,
        "{:?} {:?}",
        readings.fill(),
        before
    );
    assert_eq!(readings.losses(), tutti_units::Samples::ZERO);
    // A rate that no longer matches is still refused on the second prepare.
    drop(again);
    assert!(matches!(
        refusal(prepare_alone(&mut inlet, &transport_losses())),
        InletError::RateMismatch { .. }
    ));
}

#[test]
fn an_event_inlet_prepares_again_once_its_processor_is_dropped_and_not_before() {
    let (mut inlet, mut writer) = EventInlet::new(8);
    writer.push(Frame::new(0), Default::default()).unwrap();
    let first = tutti_graph_node::testing::NodeRig::<f32>::prepare(&mut inlet, config(16)).unwrap();
    assert_eq!(
        refusal(prepare_alone::<f32>(&mut inlet, &config(16))),
        InletError::AlreadyPrepared
    );
    drop(first);
    assert!(prepare_alone::<f32>(&mut inlet, &config(16)).is_ok());
}
