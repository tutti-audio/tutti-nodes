# The tutti-nodes Contributor Guide

This guide is for the people who change the nodes. The [Reference](../../reference/src/README.md) says what every node
shall do; this guide says how the repository is built, why it is shaped as it is, and how to test a change.

- **The crates and their layering** names the crates, what each holds and which way their dependencies point.
- **How to test** gives the rules every test follows, what the contract crate checks and how to prove that a test can fail.
- **Open points** lists what the node interface and the dsp crates lack or make awkward for a node, found while building
  the first nodes.
- **Decisions** records the owner's decisions, with their dates.

The API of each crate is in its `//!` rustdoc, and each crate's README says what it holds.
