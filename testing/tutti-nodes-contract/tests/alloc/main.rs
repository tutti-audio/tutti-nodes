//! The allocation check runs a node inside `assert_no_alloc`, which aborts on an allocation: this
//! binary installs the allocator, so a node that passes here allocated nothing in `process`.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

#[path = "../checks/probe.rs"]
mod probe;

use probe::{Fault, SHAPE, instance};
use tutti_graph_node::RenderConfig;
use tutti_nodes_contract::process_does_not_allocate;

#[test]
fn a_pass_through_node_allocates_nothing_in_process_at_f32_and_f64() {
    process_does_not_allocate(
        || instance::<f32>(Fault::AddsTheControl),
        SHAPE,
        RenderConfig::default(),
    );
    process_does_not_allocate(
        || instance::<f64>(Fault::None),
        SHAPE,
        RenderConfig::default(),
    );
}
