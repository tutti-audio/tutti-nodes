//! The state-variable filter node: the checks every node passes, the analytic response of each
//! of its responses, the control inputs, idle and the two float widths.
//!
//! The binary installs `Counting`, so the allocation check aborts on an allocation in `process`.

use tutti_graph_contract::Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

mod contract;
mod figures;
mod idle;
mod modulation;
mod precision;
mod response;
mod skip_write;
mod support;
