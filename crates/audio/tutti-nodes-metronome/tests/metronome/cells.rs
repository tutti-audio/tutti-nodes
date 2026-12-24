//! Each node that reads a published cell names it (N110).

use tutti_nodes_contract::names_the_cells_it_reads;
use tutti_nodes_contract::song::stopped_on;
use tutti_nodes_metronome::{Metronome, Publisher};

#[test]
fn a_metronome_names_its_transport() {
    names_the_cells_it_reads::<f64, _>(|| Metronome::new(&Publisher::new(stopped_on(0.0))).0, 1);
}
