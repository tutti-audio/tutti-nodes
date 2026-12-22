//! A cell written while a modulator node is skipped is heard from the first call after it. A depth is
//! read against the same node called through the silence. A carrier's frequency and a shift move
//! the carrier's phase for as long as they are in force, and the first call after a skip moves the
//! carrier over every skipped frame at the cell it reads then, so those two are read against that
//! figure.

use std::f64::consts::TAU;
use tutti_buffers::{Block, ChannelCount, ChannelMap, Planes, PlanesMut};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_modulator as dsp;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{
    Instance, Shape, SkipWrite, write_while_skipped_gives, write_while_skipped_is_heard,
};
use tutti_nodes_modulator::{AutoPan, FrequencyShifter, LfoWave, RingModulator, Tremolo};
use tutti_units::{Bipolar, Db, Hz, SampleRate, Samples, Tail};

const ONE: Shape = Shape {
    signals: 1,
    controls: 1,
};
const TWO: Shape = Shape {
    signals: 1,
    controls: 2,
};

/// The blocks of silence, longer than the tail of every node here and the hundred blocks that
/// follow the write.
const SILENT: usize = 600;

fn heard<N: Node<f64> + 'static, W: FnOnce() + 'static>(
    shape: Shape,
    mut make: impl FnMut() -> (N, W),
) {
    write_while_skipped_is_heard(
        || {
            let (node, write) = make();
            (Instance::new(node), write)
        },
        shape,
        RenderConfig::default(),
        SkipWrite::new(SILENT),
        1e-5,
    );
}

#[test]
fn a_tremolo_depth_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(TWO, || {
        let (node, controls) = Tremolo::new(
            ChannelMap::MONO,
            LfoWave::Sine,
            Hz::new(5.0),
            Bipolar::new(0.2).unwrap(),
        );
        (node, move || {
            controls.depth.store(Bipolar::new(1.0).unwrap())
        })
    });
}

#[test]
fn an_auto_pan_depth_written_while_skipped_is_heard_from_the_first_call_after_it() {
    // The auto-pan has a stereo signal input.
    heard(TWO, || {
        let (node, controls) =
            AutoPan::new(LfoWave::Sine, Hz::new(5.0), Bipolar::new(0.2).unwrap());
        (node, move || {
            controls.depth.store(Bipolar::new(1.0).unwrap())
        })
    });
}

#[test]
fn a_carrier_frequency_written_while_skipped_runs_the_whole_skip_at_the_new_frequency() {
    let script = SkipWrite::new(SILENT);
    // The ring modulator has no tail: the first silent block, block 4, reports, and the carrier has
    // then run five blocks at 1 kHz.
    let reported = 5 * script.block as u64;
    write_while_skipped_gives(
        || {
            let (node, controls) = RingModulator::<f64>::new(ChannelMap::MONO, Hz::new(1_000.0));
            (Instance::new(node), move || {
                controls.frequency.store(Hz::new(1_500.0));
            })
        },
        ONE,
        RenderConfig::default(),
        script,
        |_, _, frame| {
            let cycles =
                (1_000.0 * reported as f64 + 1_500.0 * (frame - reported) as f64) / 48_000.0;
            script.signal.at(0, 0, frame) * (TAU * cycles).sin()
        },
        1e-9,
    );
}

#[test]
fn a_shift_written_while_skipped_runs_the_whole_skip_at_the_new_shift() {
    let script = SkipWrite::new(SILENT);
    let aim = |shift| dsp::FrequencyShifterControls {
        shift: Hz::new(shift),
    };
    let mut shifter =
        dsp::FrequencyShifter::<f64>::new(ChannelCount::MONO, SampleRate::HZ_48000, &aim(1_000.0));
    // The node is skipped after the silent call that completes the ring-out of the networks, to the
    // nodes' idle floor of -120 dB; the signal comes back after the last silent block.
    let Tail::Finite(tail) = shifter.tail(Db::new(-120.0)) else {
        panic!("the shifter has a finite tail");
    };
    let reported = 4 * script.block + tail.get().div_ceil(script.block).max(1) * script.block;
    let resumed = (4 + SILENT) * script.block;
    shifter.advance(Samples::new(reported));
    shifter.retarget(&aim(1_500.0));
    shifter.advance(Samples::new(resumed - reported));
    let input: Vec<f64> = (0..script.after * script.block)
        .map(|n| script.signal.at(0, 0, (resumed + n) as u64))
        .collect();
    let mut output = vec![0.0; input.len()];
    let zeros = vec![0.0; input.len()];
    let shift = Modulation {
        law: Offset::Linear,
        frames: &zeros,
    };
    let mut block = Block::new(
        Planes::new(&input, ChannelCount::MONO).unwrap(),
        PlanesMut::new(&mut output, ChannelCount::MONO).unwrap(),
    )
    .unwrap();
    shifter
        .process(dsp::FrequencyShifterSignals { shift }, &mut block)
        .unwrap();
    write_while_skipped_gives(
        || {
            let (node, controls) = FrequencyShifter::<f64>::new(ChannelMap::MONO, Hz::new(1_000.0));
            (Instance::new(node), move || {
                controls.shift.store(Hz::new(1_500.0));
            })
        },
        ONE,
        RenderConfig::default(),
        script,
        move |_, _, frame| match usize::try_from(frame).unwrap().checked_sub(resumed) {
            Some(n) => output[n],
            None => 0.0,
        },
        1e-9,
    );
}
