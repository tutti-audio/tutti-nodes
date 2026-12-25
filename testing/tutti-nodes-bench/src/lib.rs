//! Holds the bench `overhead`: what a node costs on top of the dsp it runs.
//!
//! `cargo bench -p tutti-nodes-bench` runs each node through the node rig of `tutti-graph-node`
//! at 512 and at 64 frames, stereo `f32`, with its control inputs silent (`rest`) and moving at
//! every frame (`driven`), beside the bare dsp call for the same block (`dsp`, `dsp_driven`).
//! The `rig` rows are a processor that does nothing over the same ports: what the rig itself
//! costs, which every `rest` and `driven` row holds.
