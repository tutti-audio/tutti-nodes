//! The table of every node of the repository, with the latency each states, and the checks each
//! entry runs (N111). `docs/check-nodes.sh` refuses a node the table lacks.
//!
//! An entry runs `check_node` on the node at f32, with f64 beside it and a change of each knob and
//! setting, leaving out what the entry names with its reason. At both widths it also checks the
//! declared latency and the main audio input, and runs on their own the checks of latency, of the
//! samples written, of the cut and of allocation. What a node sends or stops when it is removed is
//! held to what the entry says it releases. A sink, a node with no output, has its readings
//! checked at f64 too.

mod row;
mod sinks;
mod table;

use tutti_graph_contract::Counting;

#[global_allocator]
static ALLOC: Counting = Counting;
