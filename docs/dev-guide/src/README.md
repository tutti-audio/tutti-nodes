# The tutti-nodes Contributor Guide

This guide is for someone about to change the nodes and new to how they are built. It assumes you know Rust. It
does not assume you have written audio code.

A *node* is one box in an audio graph: it reads signals or events, and writes signals or events, a block of
frames at a time. The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph); the signal
processing is [tutti-dsp](https://github.com/tutti-audio/tutti-dsp). This repository is what joins them: a node
owns the settings an app moves, reads its ports, calls the dsp code and tells the graph what it needs to know.

The [Reference](../../reference/src/README.md) says what every node shall do. This guide says why, and how.

- **[The crates](crates.md):** what kinds of crate there are, and where a new thing goes. Read it first.
- **[Writing a node](writing-a-node.md):** the steps, from the dsp type to a tested node.
- **[How to test](testing.md):** the rules every test follows, the checks every node passes, and the commands.
- **[Open points](open-points.md):** what the nodes still lack. Look here before you report something as new.
- **[Decisions](decisions.md):** why the design is as it is. Look here before you propose to change it.

The API of each crate is in its rustdoc, and each crate's README says what it is for.
