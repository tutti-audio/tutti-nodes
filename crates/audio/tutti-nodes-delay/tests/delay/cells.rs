//! Each node that reads a published cell names it (N110).

use std::num::NonZeroUsize;
use tutti_buffers::ChannelMap;
use tutti_dsp_delay_line::{DelayTime, NoteTimes};
use tutti_dsp_time_varying_delay::{Sweep, SweepRange};
use tutti_music::NoteDuration;
use tutti_nodes_contract::names_the_cells_it_reads;
use tutti_nodes_contract::song::stopped_on;
use tutti_nodes_delay::tutti_timeline::Transport;
use tutti_nodes_delay::{FeedbackDelay, Phaser, Publisher, SweptDelay};
use tutti_units::{BeatDuration, Feedback, Phase, Seconds};

/// The publisher of a transport, which the node alone keeps a clone of.
fn session() -> Publisher<Transport> {
    Publisher::new(stopped_on(0.0))
}

fn second() -> DelayTime {
    DelayTime::new(Seconds::new(1.0)).unwrap()
}

#[test]
fn a_synced_feedback_delay_names_its_transport() {
    names_the_cells_it_reads::<f64, _>(
        || {
            FeedbackDelay::synced(
                ChannelMap::MONO,
                second(),
                &session(),
                NoteTimes::linked(NoteDuration::QUARTER),
                Feedback::new(0.5).unwrap(),
            )
            .unwrap()
            .0
        },
        1,
    );
}

#[test]
fn a_synced_swept_delay_names_its_transport() {
    names_the_cells_it_reads::<f64, _>(
        || {
            SweptDelay::synced(
                ChannelMap::MONO,
                second(),
                Sweep::CHORUS,
                Phase::START,
                &session(),
                BeatDuration::new(1.0),
            )
            .0
        },
        1,
    );
}

#[test]
fn a_synced_phaser_names_its_transport() {
    names_the_cells_it_reads::<f64, _>(
        || {
            Phaser::synced(
                ChannelMap::MONO,
                NonZeroUsize::MIN,
                SweepRange::DEFAULT,
                &session(),
                BeatDuration::new(1.0),
            )
            .0
        },
        1,
    );
}
