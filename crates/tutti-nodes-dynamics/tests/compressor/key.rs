//! The side-chain key: a second port that only a compressor built with `Key::SideChain` declares.

use crate::support::{OWN, SIDE_CHAIN, blocks, compressor, samples_unwired};
use tutti_buffers::ChannelMap;
use tutti_graph_contract::{InputBlock, Source};
use tutti_graph_node::RenderConfig;
use tutti_graph_node::testing::prepare_alone;
use tutti_nodes_dynamics::{Compressor, Key};

#[test]
fn a_loud_key_cuts_a_quiet_signal_by_the_level_of_the_key() {
    // The signal is -20 dB, under the threshold of -18 dB; the key is 0 dB, 18 dB over it: a cut of
    // 13.5 dB at 4:1, on the signal.
    let step = InputBlock::new(480, Source::Constant(0.1), Source::Silence)
        .with_signal(1, Source::Constant(1.0));
    let out = samples_unwired(
        compressor::<f64>(Key::SideChain).0,
        SIDE_CHAIN,
        &blocks(48, step),
    );
    let want = 0.1 * 10f64.powf(-13.5 / 20.0);
    let last = *out.last().unwrap();
    assert!(
        (last - want).abs() <= 1e-9 * want,
        "got {last}, want {want}"
    );
}

#[test]
fn a_quiet_key_leaves_a_loud_signal_alone() {
    let step = InputBlock::new(480, Source::Constant(1.0), Source::Silence)
        .with_signal(1, Source::Constant(0.01));
    let out = samples_unwired(
        compressor::<f64>(Key::SideChain).0,
        SIDE_CHAIN,
        &blocks(48, step),
    );
    assert!(out.iter().all(|&x| x == 1.0), "{:?}", &out[..4]);
}

#[test]
fn a_silent_key_cuts_nothing_whatever_the_signal() {
    // The signal of 1.0 is 18 dB over the threshold; a key with nothing on it is silence.
    let step = InputBlock::new(480, Source::Constant(1.0), Source::Silence)
        .with_signal(1, Source::Silence);
    let out = samples_unwired(
        compressor::<f64>(Key::SideChain).0,
        SIDE_CHAIN,
        &blocks(8, step),
    );
    assert!(out.iter().all(|&x| x == 1.0), "{:?}", &out[..4]);
}

#[test]
fn an_own_key_has_no_second_port_and_a_side_chain_has_one() {
    for (key, shape) in [(Key::Own, OWN), (Key::SideChain, SIDE_CHAIN)] {
        let (mut node, _) = compressor::<f32>(key);
        let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
        assert_eq!(
            declaration.audio_inputs().len(),
            shape.signals + shape.controls
        );
        assert_eq!(declaration.audio_outputs().len(), 1);
    }
}

#[test]
fn a_stereo_compressor_declares_a_stereo_key_and_mono_control_inputs() {
    let (mut node, _) = Compressor::<f32>::new(ChannelMap::STEREO, Key::SideChain);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    let maps: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    let mut want = vec![ChannelMap::MONO; 7];
    want[..2].fill(ChannelMap::STEREO);
    assert_eq!(maps, want);
    let outputs: Vec<_> = declaration
        .audio_outputs()
        .iter()
        .map(|(_, map)| *map)
        .collect();
    assert_eq!(outputs, [ChannelMap::STEREO]);
}

#[test]
fn the_ports_are_the_signal_the_control_inputs_then_the_output_without_a_side_chain() {
    let (mut node, _) = compressor::<f32>(Key::Own);
    let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
    assert_eq!(declaration.audio_inputs().len(), 6);
    assert!(declaration.audio_in_places().is_empty());
}
