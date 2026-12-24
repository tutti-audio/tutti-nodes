//! The graphic equalizer: a bank of cookbook bells at the ISO 266 centres, one gain each.

use crate::common::{
    Checks, assert_near, assert_widths_agree, at_rest, every_check_at_both_widths, gain_at,
    idle_reports_are_honest_at,
};
use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_nodes_contract::{Instance, Shape, Source};
use tutti_nodes_filter::{GraphicBands, GraphicControls, GraphicEq};
use tutti_units::{Db, SampleRate, Samples};

const BANKS: [GraphicBands; 2] = [GraphicBands::Octave, GraphicBands::ThirdOctave];

fn shape(bands: GraphicBands) -> Shape {
    Shape {
        signals: 1,
        controls: bands.count(),
    }
}

fn amplitude_of(db: f64) -> f64 {
    Db::new(db).to_amplitude().get()
}

fn graphic_eq<F: Float>(map: ChannelMap, bands: GraphicBands) -> (GraphicEq<F>, GraphicControls) {
    GraphicEq::new(map, bands)
}

fn moving<F: Float>(map: ChannelMap, bands: GraphicBands) -> Instance<F> {
    moving_every(map, bands, 1)
}

/// [`moving`] with the cells moved once every `blocks` blocks.
fn moving_every<F: Float>(map: ChannelMap, bands: GraphicBands, blocks: usize) -> Instance<F> {
    let (node, controls) = graphic_eq::<F>(map, bands);
    Instance::new(node).with_tweak(move |block| {
        let block = block / blocks;
        for (band, gain) in controls.gains.iter().enumerate() {
            gain.store(Db::new(6.0 * ((block + band) % 5) as f64 - 12.0));
        }
    })
}

#[test]
fn the_ports_are_the_signal_then_one_gain_input_for_each_band() {
    for bands in BANKS {
        let (mut node, _) = graphic_eq::<f32>(ChannelMap::STEREO, bands);
        let (declaration, _) = prepare_alone(&mut node, &RenderConfig::default()).unwrap();
        let inputs: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
        assert_eq!(inputs.len(), 1 + bands.count());
        assert_eq!(inputs[0], ChannelMap::STEREO);
        assert!(inputs[1..].iter().all(|&map| map == ChannelMap::MONO));
        let outputs: Vec<_> = declaration
            .audio_outputs()
            .iter()
            .map(|(_, m)| *m)
            .collect();
        assert_eq!(outputs, [ChannelMap::STEREO]);
        assert_eq!(shape(bands).signals + shape(bands).controls, inputs.len());
    }
}

#[test]
fn every_bank_passes_the_checks_at_both_widths_mono_and_stereo() {
    for bands in BANKS {
        every_check_at_both_widths(
            shape(bands),
            Checks::ALL,
            |map| moving::<f32>(map, bands),
            |map| moving::<f64>(map, bands),
        );
    }
}

#[test]
fn the_idle_reports_are_honest_for_every_bank() {
    // The tail of a bank is a count of frames that grows with the rate, and the third-octave bank's
    // is the longest (hundreds of thousands of frames at 48 kHz at +12 dB), so the banks render at
    // 8 kHz, where the lowest bands ring for a sixth as many frames and the bands above Nyquist are
    // designed just under it.
    let config = RenderConfig::new(
        SampleRate::new(8_000.0).unwrap(),
        MaxBlock::new(Samples::new(512)).unwrap(),
        RenderMode::Realtime,
    );
    for (bands, silent) in [
        (GraphicBands::Octave, 300),
        (GraphicBands::ThirdOctave, 400),
    ] {
        idle_reports_are_honest_at(
            // A move that shortens the tail starts the count again, so the cells move 100 blocks apart,
            // longer than the ring-out.
            || moving_every::<f32>(ChannelMap::MONO, bands, 100),
            shape(bands),
            config,
            512,
            silent,
        );
    }
}

#[test]
fn f32_and_f64_agree_to_a_few_units_in_the_last_place_for_every_bank() {
    for bands in BANKS {
        assert_widths_agree(
            || moving::<f32>(ChannelMap::STEREO, bands),
            || moving::<f64>(ChannelMap::STEREO, bands),
            shape(bands),
            1e-3,
        );
    }
}

#[test]
fn a_flat_bank_is_the_identity() {
    for bands in BANKS {
        for hz in [100.0, 1_000.0, 8_000.0] {
            assert_near(
                gain_at(
                    graphic_eq::<f64>(ChannelMap::MONO, bands).0,
                    shape(bands),
                    hz,
                    &[],
                ),
                1.0,
                1e-9,
                &format!("{bands:?} at {hz} Hz"),
            );
        }
    }
}

#[test]
fn a_bank_with_every_band_boosted_has_gain_one_at_dc() {
    // Every band at +6 dB: a cookbook bell has gain 1 at DC, so the cascade has too.
    for bands in BANKS {
        let (node, controls) = graphic_eq::<f64>(ChannelMap::MONO, bands);
        for gain in controls.gains.iter() {
            gain.store(Db::new(6.0));
        }
        assert_near(
            at_rest(node, shape(bands)),
            1.0,
            1e-9,
            &format!("{bands:?} at DC"),
        );
    }
}

#[test]
fn a_band_boosted_with_the_others_flat_has_its_gain_at_its_centre() {
    // The 1 kHz band at +12 dB with every other band at 0 dB, which is the identity.
    let bands = GraphicBands::Octave;
    let (node, controls) = graphic_eq::<f64>(ChannelMap::MONO, bands);
    controls.gains[5].store(Db::new(12.0));
    let got = gain_at(node, shape(bands), 1_000.0, &[]);
    assert_near(got, amplitude_of(12.0), 1e-6, "gain at 1 kHz");
}

#[test]
fn a_gain_control_input_adds_its_decibels_to_the_band() {
    let bands = GraphicBands::Octave;
    let (node, controls) = graphic_eq::<f64>(ChannelMap::MONO, bands);
    controls.gains[5].store(Db::new(6.0));
    assert_near(
        gain_at(node, shape(bands), 1_000.0, &[(5, Source::Constant(6.0))]),
        amplitude_of(12.0),
        1e-6,
        "gain at 1 kHz",
    );
}
