//! Each node that reads a published cell names it (N110).

use tutti_nodes_contract::names_the_cells_it_reads;
use tutti_nodes_contract::song::stopped_on;
use tutti_nodes_modulation::tutti_timeline::Transport;
use tutti_nodes_modulation::{Automation, BreakpointCurve, Lfo, LfoWave, Publisher};
use tutti_units::BeatDuration;

/// The publisher of a transport, which the node alone keeps a clone of.
fn session() -> Publisher<Transport> {
    Publisher::new(stopped_on(0.0))
}

#[test]
fn a_synced_lfo_names_its_transport() {
    names_the_cells_it_reads::<f64, _>(
        || Lfo::synced(LfoWave::Sine, &session(), BeatDuration::new(1.0)).0,
        1,
    );
}

#[test]
fn automation_names_its_transport_and_its_curve() {
    names_the_cells_it_reads::<f64, _>(
        || Automation::new(&session(), BreakpointCurve::default()).0,
        2,
    );
}
