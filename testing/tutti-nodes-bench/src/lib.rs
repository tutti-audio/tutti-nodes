//! Measures what a node costs on top of the signal processing inside it.
//!
//! The crate is only a benchmark, `overhead`:
//!
//! ```text
//! cargo bench -p tutti-nodes-bench
//! ```
//!
//! It runs each node alone, with the node rig of `tutti-graph-node`, on stereo `f32` blocks of 512
//! and 64 frames. The rows of its report are:
//!
//! | Row | What is measured |
//! |---|---|
//! | `rest` | the node, with its control inputs silent |
//! | `driven` | the node, with its control inputs moving on every frame |
//! | `dsp` | the bare DSP call for the same block |
//! | `dsp_driven` | the bare DSP call, with its signals moving |
//! | `rig`, `rig_3_controls` | a processor that does nothing, on ports like the node's |
//!
//! A `rig` row is what the rig itself costs. Every `rest` and `driven` row includes such a cost.
