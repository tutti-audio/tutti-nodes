//! The checks every tutti node passes.
//!
//! A check takes `make`, a closure that builds a fresh [`Instance`] of the node each time it is
//! called, the [`Shape`] of the node's audio ports and a `RenderConfig`; it panics with a message
//! that names the failed rule. The checks run through [`NodeRig`](tutti_graph_node::testing::NodeRig)
//! and, where a check needs an input flagged silent or a node skipped while idle, through a driver
//! of this crate built on the public `PortViews` and `Io`, because the rig flags no input silent
//! and honours no idle report.
//!
//! A node under test has audio inputs and audio outputs only: no in-place port and no event port.
//! Its audio inputs are `signals` ports of any width followed by `controls` mono control inputs.
//!
//! | Check | Rule |
//! |---|---|
//! | [`writes_every_output_sample`] | every sample of every output is written, on every call |
//! | [`non_finite_input_does_not_latch`] | a NaN or an infinity is passed on and nothing is kept |
//! | [`impulse_arrives_at_latency`] | the first response is at the declared latency |
//! | [`idle_is_honest`] | honouring or dropping the idle reports gives the same bits |
//! | [`silent_control_equals_cell`] | a silent control input moves nothing |
//! | [`process_does_not_allocate`] | `process` allocates and frees nothing |
#![forbid(unsafe_code)]

mod check;
mod drive;
mod script;

pub use check::{
    IdleSummary, Rendered, idle_is_honest, impulse_arrives_at_latency,
    non_finite_input_does_not_latch, process_does_not_allocate, render, render_honouring_idle,
    silent_control_equals_cell, writes_every_output_sample,
};
pub use script::{Instance, MAX_CONTROLS, Shape, Source, Step, standard_script};
