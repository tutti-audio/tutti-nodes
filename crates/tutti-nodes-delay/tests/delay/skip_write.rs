//! A cell written while a delay node is skipped is heard from the first call after it, against the
//! same node called through the silence.

use std::num::NonZeroUsize;
use tutti_buffers::ChannelMap;
use tutti_dsp_delay_line::DelayTime;
use tutti_dsp_time_varying_delay::SweepRange;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_contract::{Instance, Shape, SkipWrite, write_while_skipped_is_heard};
use tutti_nodes_delay::{FeedbackDelay, FeedbackDelayControls, Phaser, SweptDelay, Vibrato};
use tutti_units::{Cents, Feedback, Hz, Normalized, Seconds};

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
        1e-5,
    );
}

#[test]
fn a_delay_time_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(2, 600, || {
        let (node, controls): (_, FeedbackDelayControls) = FeedbackDelay::new(
            ChannelMap::MONO,
            DelayTime::new(Seconds::new(0.01)).unwrap(),
            Seconds::new(0.003),
            Feedback::new(0.3).unwrap(),
        );
        (node, move || controls.time.store(Seconds::new(0.001)))
    });
}

#[test]
fn a_swept_delay_centre_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(4, 600, || {
        let (node, controls) = SweptDelay::chorus(ChannelMap::MONO);
        controls.centre.store(Seconds::new(0.002));
        controls.depth.store(Seconds::new(0.000_5));
        (node, move || controls.centre.store(Seconds::new(0.001)))
    });
}

#[test]
fn a_vibrato_centre_written_while_skipped_is_heard_from_the_first_call_after_it() {
    heard(3, 600, || {
        let (node, controls) = Vibrato::new(
            ChannelMap::MONO,
            Seconds::new(0.002),
            Cents::new(10.0),
            Hz::new(4.0),
        );
        (node, move || controls.centre.store(Seconds::new(0.001)))
    });
}

#[test]
fn a_phaser_feedback_written_while_skipped_is_heard_from_the_first_call_after_it() {
    // A phaser has no proven tail: it is skipped once every chain is exactly at rest.
    heard(3, 4_000, || {
        let (node, controls) = Phaser::new(
            ChannelMap::MONO,
            NonZeroUsize::new(4).unwrap(),
            SweepRange::DEFAULT,
        );
        controls.depth.store(Normalized::new(0.5).unwrap());
        (node, move || {
            controls.feedback.store(Feedback::new(0.7).unwrap())
        })
    });
}
