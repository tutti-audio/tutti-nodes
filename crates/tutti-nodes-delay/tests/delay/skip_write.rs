//! A cell written while a delay node is skipped wakes it, and the node plays as the same node
//! called through the silence does, bit for bit.

use std::num::NonZeroUsize;
use tutti_buffers::ChannelMap;
use tutti_dsp_delay_line::DelayTime;
use tutti_dsp_time_varying_delay::SweepRange;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{
    CellWrite, Instance, Shape, SkipWrite, Source, Step, every_cell_wakes,
    first_call_equals_silence_before, idle_is_honest, write_while_skipped_is_heard,
};
use tutti_nodes_delay::{
    FeedbackDelay, FeedbackDelayControls, Phaser, PhaserControls, SweptDelay, SweptDelayControls,
    Vibrato, VibratoControls,
};
use tutti_param::{Param, ParamValue};
use tutti_units::{Cents, Feedback, Hz, Normalized, Seconds};

/// The blocks of silence: long enough for the echoes of the node called all along to reach exact
/// zero and the hundred blocks that follow the write.
const SILENT: usize = 1_600;

/// As [`SILENT`], for a phaser, which has no proven tail: it is skipped once every chain is exactly
/// at rest.
const PHASER_SILENT: usize = 4_000;

fn heard<N: Node<f64> + 'static, W: FnOnce() + 'static>(
    controls: usize,
    silent: usize,
    mut make: impl FnMut() -> (N, W),
) {
    write_while_skipped_is_heard(
        || {
            let (node, write) = make();
            (Instance::new(node), write)
        },
        Shape {
            signals: 1,
            controls,
        },
        RenderConfig::default(),
        SkipWrite::new(silent),
        0.0,
    );
}

/// The write of `value` to `cell`, as the cell `name`.
fn cell_write<T: ParamValue + 'static>(name: &'static str, cell: Param<T>, value: T) -> CellWrite {
    CellWrite::new(name, move || cell.store(value))
}

/// Every cell of the node `make` gives, with a write for each, wakes it.
fn cells<N: Node<f64> + 'static>(
    controls: usize,
    silent: usize,
    mut make: impl FnMut() -> (N, Vec<CellWrite>),
) {
    every_cell_wakes(
        || {
            let (node, writes) = make();
            (Instance::new(node), writes)
        },
        Shape {
            signals: 1,
            controls,
        },
        0,
        RenderConfig::default(),
        SkipWrite::new(silent),
        0.0,
    );
}

/// A node first called at frame 1003 whose cells were written before that call plays as the node
/// there from frame 0 with the same write: it takes the cells at once, and its oscillator ran the
/// frames before at the written rate.
fn written_before_the_first_call<N: Node<f64> + 'static, W: FnOnce() + 'static>(
    controls: usize,
    mut make: impl FnMut() -> (N, W),
) {
    first_call_equals_silence_before(
        || {
            let (node, write) = make();
            Instance::new(node).with_tweak_at(0, write)
        },
        Shape {
            signals: 1,
            controls,
        },
        RenderConfig::default(),
        1_003,
    );
}

fn delay() -> (FeedbackDelay<f64>, FeedbackDelayControls) {
    FeedbackDelay::new(
        ChannelMap::MONO,
        DelayTime::new(Seconds::new(0.01)).unwrap(),
        Seconds::new(0.003),
        Feedback::new(0.3).unwrap(),
    )
}

/// A chorus around 2 ms, so that it rings out in the silence.
fn chorus() -> (SweptDelay<f64>, SweptDelayControls) {
    let (node, controls) = SweptDelay::chorus(ChannelMap::MONO);
    controls.centre.store(Seconds::new(0.002));
    controls.depth.store(Seconds::new(0.000_5));
    (node, controls)
}

fn vibrato() -> (Vibrato<f64>, VibratoControls) {
    Vibrato::new(
        ChannelMap::MONO,
        Seconds::new(0.002),
        Cents::new(10.0),
        Hz::new(4.0),
    )
}

fn phaser() -> (Phaser<f64>, PhaserControls) {
    let (node, controls) = Phaser::new(
        ChannelMap::MONO,
        NonZeroUsize::new(4).unwrap(),
        SweepRange::DEFAULT,
    );
    controls.depth.store(Normalized::new(0.5).unwrap());
    (node, controls)
}

#[test]
fn a_delay_time_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(2, SILENT, || {
        let (node, controls) = delay();
        (node, move || controls.time.store(Seconds::new(0.001)))
    });
}

#[test]
fn a_swept_delay_centre_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(4, SILENT, || {
        let (node, controls) = chorus();
        (node, move || controls.centre.store(Seconds::new(0.001)))
    });
}

#[test]
fn a_vibrato_centre_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(3, SILENT, || {
        let (node, controls) = vibrato();
        (node, move || controls.centre.store(Seconds::new(0.001)))
    });
}

#[test]
fn a_phaser_feedback_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(3, PHASER_SILENT, || {
        let (node, controls) = phaser();
        (node, move || {
            controls.feedback.store(Feedback::new(0.7).unwrap())
        })
    });
}

#[test]
fn every_cell_of_the_feedback_delay_wakes_it() {
    cells(2, SILENT, || {
        let (node, controls) = delay();
        let FeedbackDelayControls { time, feedback } = controls;
        let writes = vec![
            cell_write("time", time, Seconds::new(0.001)),
            cell_write("feedback", feedback, Feedback::new(0.5).unwrap()),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_swept_delay_wakes_it() {
    cells(4, SILENT, || {
        let (node, controls) = chorus();
        let SweptDelayControls {
            centre,
            depth,
            rate,
            feedback,
        } = controls;
        let writes = vec![
            cell_write("centre", centre, Seconds::new(0.001)),
            cell_write("depth", depth, Seconds::new(0.000_2)),
            cell_write("rate", rate, Hz::new(3.0)),
            cell_write("feedback", feedback, Feedback::new(0.5).unwrap()),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_vibrato_wakes_it() {
    cells(3, SILENT, || {
        let (node, controls) = vibrato();
        let VibratoControls {
            centre,
            swing,
            rate,
        } = controls;
        let writes = vec![
            cell_write("centre", centre, Seconds::new(0.001)),
            cell_write("swing", swing, Cents::new(30.0)),
            cell_write("rate", rate, Hz::new(7.0)),
        ];
        (node, writes)
    });
}

#[test]
fn every_cell_of_the_phaser_wakes_it() {
    cells(3, PHASER_SILENT, || {
        let (node, controls) = phaser();
        let PhaserControls {
            rate,
            depth,
            feedback,
        } = controls;
        let writes = vec![
            cell_write("rate", rate, Hz::new(3.0)),
            cell_write("depth", depth, Normalized::new(1.0).unwrap()),
            cell_write("feedback", feedback, Feedback::new(0.7).unwrap()),
        ];
        (node, writes)
    });
}

#[test]
fn a_delay_added_mid_stream_takes_the_cells_written_before_its_first_call() {
    written_before_the_first_call(2, || {
        let (node, controls) = delay();
        (node, move || {
            controls.time.store(Seconds::new(0.002));
            controls.feedback.store(Feedback::new(0.6).unwrap());
        })
    });
}

#[test]
fn a_swept_delay_added_mid_stream_takes_the_cells_written_before_its_first_call() {
    written_before_the_first_call(4, || {
        let (node, controls) = chorus();
        (node, move || {
            controls.centre.store(Seconds::new(0.001));
            controls.rate.store(Hz::new(3.0));
        })
    });
}

#[test]
fn a_vibrato_added_mid_stream_takes_the_cells_written_before_its_first_call() {
    written_before_the_first_call(3, || {
        let (node, controls) = vibrato();
        (node, move || {
            controls.centre.store(Seconds::new(0.001));
            controls.rate.store(Hz::new(7.0));
        })
    });
}

#[test]
fn a_phaser_added_mid_stream_takes_the_cells_written_before_its_first_call() {
    written_before_the_first_call(3, || {
        let (node, controls) = phaser();
        (node, move || {
            controls.rate.store(Hz::new(3.0));
            controls.feedback.store(Feedback::new(0.7).unwrap());
        })
    });
}

#[test]
fn a_phaser_whose_rate_input_falls_silent_between_grid_points_is_skipped_at_the_cells_rate() {
    // The rate input is driven while the chains die away, and falls silent in a call of 5 frames
    // that holds no point of the grid: the aim is still the driven rate there.
    let driven = |frames| {
        Step::new(frames, Source::Silence, Source::Silence).with_control(0, Source::Constant(1.0))
    };
    let quiet = Step::new(64, Source::Silence, Source::Silence);
    let sound = Step::new(64, Source::Noise(0.5), Source::Silence);
    let mut script = vec![sound; 4];
    script.extend(vec![driven(64); PHASER_SILENT]);
    script.push(driven(3));
    script.push(Step::new(5, Source::Silence, Source::Silence));
    script.extend(vec![quiet; 100]);
    script.extend(vec![sound; 4]);
    let summary = idle_is_honest(
        || Instance::new(phaser().0),
        Shape {
            signals: 1,
            controls: 3,
        },
        RenderConfig::default(),
        &script,
    );
    assert!(
        summary.skipped > 90,
        "skipped in {} blocks",
        summary.skipped
    );
}
