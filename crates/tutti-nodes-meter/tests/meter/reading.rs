//! The readings are exact: the quantity and the frame come out as the node measured them, and a
//! node prepared again writes the same readings.

use crate::support::{Played, frames};
use tutti_buffers::ChannelMap;
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_meter::{Level, LevelMeter, StereoMeter};
use tutti_units::Seconds;

const BLOCK: usize = 480;

/// A level is not rounded: a peak of 0.1234567 reads `20 log10 0.1234567` dB (-18.1688...), which
/// is not the nearest hundredth of a decibel (-18.17).
#[test]
fn a_level_is_read_to_the_last_digit_not_to_a_hundredth_of_a_decibel() {
    let (mut node, controls) = LevelMeter::<f64>::new(ChannelMap::MONO, Level::Peak);
    let readings = controls.readings.clone();
    controls.time.store(Seconds::ZERO);
    let mut played = Played::new(&mut node);
    played.play(frames(0.1), BLOCK, &|_, _| 0.1234567, &[], |_| {});
    let got = readings.channel(0).unwrap().value().unwrap().get();
    let want = 20.0 * 0.1234567f64.log10();
    assert!((got - want).abs() <= 1e-12, "{got} against {want}");
    assert!((got - (want * 100.0).round() / 100.0).abs() > 1e-4, "{got}");
}

/// A balance is not rounded: a left channel of 1 and a right of 0.5 balance at -1/3, which is not
/// the nearest 32000th (-10667/32000).
#[test]
fn a_balance_is_read_to_the_last_digit_not_to_a_32000th() {
    let (mut node, controls) = StereoMeter::<f64>::new();
    let readings = controls.readings.clone();
    controls.time.store(Seconds::ZERO);
    let mut played = Played::new(&mut node);
    played.play(frames(0.1), BLOCK, &|c, _| [1.0, 0.5][c], &[], |_| {});
    let got = readings.balance.get().value().unwrap().get();
    assert!((got + 1.0 / 3.0).abs() <= 1e-12, "{got}");
    assert!((got + 10_667.0 / 32_000.0).abs() > 1e-6, "{got}");
}

/// The frame is not cut to 48 bits: a block that ends past 2^50 frames is stamped with all of it.
#[test]
fn a_frame_past_48_bits_is_stamped_whole() {
    let (mut node, controls) = LevelMeter::<f64>::new(ChannelMap::MONO, Level::Peak);
    let readings = controls.readings;
    let mut played = Played::new(&mut node).aligned(1 << 50, 0);
    played.block(100, &|_, _| 0.5, &[]);
    assert_eq!(readings.channel(0).unwrap().frame().get(), (1 << 50) + 100);
    assert!(readings.channel(0).unwrap().value().is_some());
}

/// A meter has one processor at a time, refused by name while one is alive; once it drops, the
/// node prepared again writes the readings the app already holds.
#[test]
fn a_meter_prepared_again_writes_the_readings_it_wrote_before() {
    let (mut node, controls) = LevelMeter::<f64>::new(ChannelMap::MONO, Level::Peak);
    let readings = controls.readings;
    let (_, first) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let refused = prepare_alone(&mut node, &RenderConfig::default())
        .err()
        .unwrap();
    assert!(
        refused.to_string().contains("one processor at a time"),
        "{refused}"
    );
    drop(first);
    let mut played = Played::new(&mut node);
    played.block(64, &|_, _| 0.5, &[]);
    assert_eq!(readings.channel(0).unwrap().frame().get(), 64);
    assert!(readings.channel(0).unwrap().value().is_some());
}
