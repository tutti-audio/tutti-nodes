//! The amplifier: the product of its two signals, its silence and the checks.

use tutti_buffers::ChannelMap;
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{
    Instance, Shape, Source, Step, channel, f32_agrees_with_f64, first_call_equals_silence_before,
    idle_is_honest, non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, played,
    process_does_not_allocate, render_honouring_idle, sound_between_silences,
    writes_every_output_sample,
};
use tutti_nodes_gain::Vca;

const SHAPE: Shape = Shape {
    signals: 2,
    controls: 0,
};

fn vca<F: tutti_buffers::Float>(map: ChannelMap) -> impl Fn() -> Instance<F> {
    move || Instance::new(Vca::<F>::new(map))
}

#[test]
fn a_vca_is_the_product_of_the_signal_and_the_gain_on_every_channel() {
    const BLOCK: usize = 64;
    let step = Step::new(
        BLOCK,
        Source::Levels([0.5, -0.25, 0.0, 0.0]),
        Source::Silence,
    )
    .with_signal(1, Source::Sine(1.0 / 32.0));
    let out = played::<f64>(vca(ChannelMap::STEREO)(), SHAPE, &[step; 4]);
    for (c, level) in [0.5, -0.25].into_iter().enumerate() {
        for (n, y) in channel(&out, BLOCK, 2, c).into_iter().enumerate() {
            let want = level * Source::Sine(1.0 / 32.0).sample_at(1, 0, n as u64);
            assert_eq!(y, want, "channel {c}, frame {n}");
        }
    }
}

#[test]
fn a_vca_with_either_input_silent_is_silent_and_skipped_once_both_are() {
    let sound = Source::Noise(0.5);
    let script = [
        Step::new(64, sound, Source::Silence),
        Step::new(64, sound, Source::Silence).with_signal(0, Source::Silence),
        Step::new(64, sound, Source::Silence).with_signal(1, Source::Silence),
        Step::new(64, Source::Silence, Source::Silence),
    ];
    let out = render_honouring_idle(
        vca::<f64>(ChannelMap::MONO)(),
        SHAPE,
        RenderConfig::default(),
        &script,
    );
    assert!(out.blocks[0].iter().any(|&y| y != 0.0));
    for block in &out.blocks[1..] {
        assert!(block.iter().all(|&y| y.to_bits() == 0), "not +0.0");
    }
    assert_eq!(out.skipped, 1, "the block with both inputs silent alone");
}

#[test]
fn the_vca_passes_the_checks() {
    let config = RenderConfig::default();
    for map in [ChannelMap::MONO, ChannelMap::STEREO] {
        writes_every_output_sample(vca::<f32>(map), SHAPE, config);
        non_finite_input_does_not_latch(vca::<f32>(map), SHAPE, config);
        output_does_not_depend_on_the_cut(vca::<f32>(map), SHAPE, config);
        process_does_not_allocate(vca::<f32>(map), SHAPE, config);
        first_call_equals_silence_before(vca::<f64>(map), SHAPE, config, 1_000);
        f32_agrees_with_f64(vca::<f32>(map), vca::<f64>(map), SHAPE, config, 1e-7);
    }
    let idle = idle_is_honest(
        vca::<f64>(ChannelMap::MONO),
        SHAPE,
        config,
        &sound_between_silences(64, 8),
    );
    assert_eq!(
        idle.skipped, 14,
        "two silences of 8 blocks, the first of each called"
    );
}
