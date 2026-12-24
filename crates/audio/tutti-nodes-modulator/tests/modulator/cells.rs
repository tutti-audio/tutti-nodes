//! Each node that reads a published cell names it (N110).

use tutti_buffers::ChannelMap;
use tutti_nodes_contract::names_the_cells_it_reads;
use tutti_nodes_contract::song::stopped_on;
use tutti_nodes_modulator::tutti_timeline::Transport;
use tutti_nodes_modulator::{AutoPan, LfoWave, Publisher, Tremolo};
use tutti_units::{BeatDuration, Bipolar};

/// The publisher of a transport, which the node alone keeps a clone of.
fn session() -> Publisher<Transport> {
    Publisher::new(stopped_on(0.0))
}

#[test]
fn a_synced_tremolo_names_its_transport() {
    names_the_cells_it_reads::<f64, _>(
        || {
            Tremolo::synced(
                ChannelMap::MONO,
                LfoWave::Sine,
                &session(),
                BeatDuration::new(1.0),
                Bipolar::MAX,
            )
            .0
        },
        1,
    );
}

#[test]
fn a_synced_auto_pan_names_its_transport() {
    names_the_cells_it_reads::<f64, _>(
        || {
            AutoPan::synced(
                LfoWave::Sine,
                &session(),
                BeatDuration::new(1.0),
                Bipolar::MAX,
            )
            .0
        },
        1,
    );
}
