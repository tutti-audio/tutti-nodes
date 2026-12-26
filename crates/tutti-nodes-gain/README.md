# tutti-nodes-gain

Gain nodes for the tutti graph: four nodes that multiply signals by gains that ramp to their targets, and one that multiplies
a signal by a signal.

| Node | What it does | Ports, in order |
|---|---|---|
| `Gain<F>` | The signal times a gain in decibels (`Param<Db>`, -144 dB, which is exact silence, up to +60 dB). | signal, gain control input, output |
| `Mix<F>` | The sum of N signals (N is the number of weights it is built with), each times its weight (`Param<Gain>`, -16 to 16). | N signals, N weight control inputs, output |
| `Crossfade<F>` | Two signals blended by a position (`Param<Normalized>`: 0 the first alone, 1 the second alone) under a `FadeLaw` chosen when it is built. | first signal, second signal, position control input, output |
| `Fade<F>` | The signal times a level (`Param<Normalized>`) that takes a length in frames, chosen when it is built, to reach each new level: a fade in is a write of 1 and a fade out a write of 0. | signal, level control input, output |
| `Vca<F>` | The signal times a gain signal, frame by frame: what an envelope drives. It has no cell. | signal, gain signal, output |

Each control is a cell the app writes through the node's `*Controls` struct and a mono control input that the node always
declares; the value on the input is added to the cell in the cell's own unit (`tutti-nodes-control`'s `Linear`: decibels for
the gain, the weight for a mix), and an unwired input adds nothing.

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_gain::Gain;
use tutti_units::Db;

let (mut gain, controls) = Gain::<f32>::new(ChannelMap::STEREO, Db::new(-6.0));
// An app moves the gain through the cell, from any thread.
controls.gain.store(Db::new(-12.0));

let (declaration, _processor) = prepare_alone(&mut gain, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 2);
assert_eq!(declaration.audio_outputs().len(), 1);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

Each gain is aimed every 16 frames (`GRID`) at the value of its control, counted from frame 0 of the graph's outputs, so the
output is the same bits whatever the renderer's block length, and moves in a straight line (`tutti_dsp_interpolation::Ramp`) to
the aim: in 16 frames for a gain, a weight and a crossfade, and in the fade's own length for a fade, which reaches its level at
exactly that many frames. Each of the four ramped nodes reports idle once its signals and control inputs are silent and every gain
has arrived, and `Vca` in any block where either of its inputs is silent; none has a tail.

The crate adapts an algorithm to the node interface and holds no algorithm of its own.

The `serde` feature turns on `Serialize` and `Deserialize` of the settings of the crates below that this one takes.
