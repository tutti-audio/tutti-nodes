# tutti-nodes-gain

Gain nodes for the tutti graph.

`Gain<F>` multiplies a signal by a gain in decibels (`Param<Db>`) that ramps to each new value. The cell is a
`GainControls` field the app writes, and the node always declares a mono control input that adds decibels to it. A gain
at `GainControls::MIN` (-144 dB) is exactly silence.

The ports are, in this order: the signal input, the gain control input and the signal output.

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_gain::Gain;
use tutti_units::Db;

let (mut gain, controls) = Gain::<f32>::new(ChannelMap::STEREO, Db::new(-6.0));
// An app moves the gain through the cell, from any thread.
controls.gain.store(Db::new(-12.0));

let (declaration, _processor) = gain.prepare(&RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 2);
assert_eq!(declaration.audio_outputs().len(), 1);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

The gain is aimed every 16 frames (`GRID`) at the control input's value, counted from frame 0 of the graph's outputs, so the
output is the same bits whatever the renderer's block length, and the amplitude moves in a straight line
(`tutti_dsp_interpolation::Ramp`) to the aim in 16 frames. The node reports idle once the signal and the control input are
silent and the amplitude has arrived.

The crate adapts an algorithm to the node interface and holds no algorithm of its own.
