# tutti-nodes-dynamics

Dynamics nodes for the tutti graph.

`Compressor<F>` is the feed-forward compressor of `tutti-dsp-dynamics` as a node, of a width (a `ChannelMap`) and a key chosen when it is built: the signal itself (`Key::Own`), or a side-chain (`Key::SideChain`), a second audio input of the signal's map that only a side-chain compressor declares. Its five controls are the threshold (`Param<Db>`), the ratio (`Param<CompressionRatio>`), the attack and the release (`Param<Seconds>`) and the makeup (`Param<Db>`). Each is a cell the app writes through `CompressorControls` and a mono control input that the node always declares; the value on the input is added to the cell as an offset (decibels for the threshold and the makeup, octaves for the ratio and the times, as `tutti-nodes-control` defines), and an unwired input adds nothing.

The ports are, in this order: the signal input, the key input (with a side-chain only), the five control inputs, and the signal output.

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_dynamics::{Compressor, Key};
use tutti_units::Db;

let (mut compressor, controls) = Compressor::<f32>::new(ChannelMap::STEREO, Key::Own);
controls.threshold.store(Db::new(-24.0));

let (declaration, _processor) = compressor.prepare(&RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 6);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

The threshold is read at every frame while its control input has sound, and the other controls every 16 frames from frame 0 of the graph's outputs, so the output is the same bits whatever the renderer's block length. The node reports idle once the signal, the key and every control input have been silent for the dsp processor's tail, which the dsp type answers (`Dynamics::tail`).

The crate adapts an algorithm to the node interface and holds no algorithm of its own.
