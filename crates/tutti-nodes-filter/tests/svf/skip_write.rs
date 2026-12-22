//! A cell written while the state-variable filter is skipped is heard from the first call after it.

use tutti_buffers::ChannelMap;
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::{Instance, Shape, SkipWrite, write_while_skipped_is_heard};
use tutti_nodes_filter::{Response, Svf};
use tutti_units::{Hz, Q};

#[test]
fn a_cutoff_written_while_skipped_is_heard_from_the_first_call_after_it() {
    write_while_skipped_is_heard(
        || {
            let (node, controls) = Svf::<f64>::new(
                ChannelMap::MONO,
                Response::LowPass,
                Hz::new(1_000.0),
                Q::BUTTERWORTH,
            );
            (Instance::new(node), move || {
                controls.cutoff.store(Hz::new(6_000.0));
            })
        },
        Shape {
            signals: 1,
            controls: 2,
        },
        RenderConfig::default(),
        SkipWrite::new(600),
        1e-5,
    );
}
