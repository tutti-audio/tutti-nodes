//! Every node that reports idle, rendered across its idle point through the real graph.
//!
//! Each case is rendered twice: once as an app renders it, where the renderer skips the idle node,
//! and once with the node woken on every block, so that it is called all along. A node that reports
//! idle before every audio output is silent from the next block on writes something the skip
//! replaces with zeros, and the two renders differ. A debug build of the renderer also counts a
//! report made over sound that was followed by sound (`NodeMetrics::idle_breaches`).

mod cases;
mod holding_gate;
mod rig;
