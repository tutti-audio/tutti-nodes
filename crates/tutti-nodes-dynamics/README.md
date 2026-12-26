# tutti-nodes-dynamics

Dynamics nodes for the tutti graph, each an adapter over a runner of `tutti-dsp-dynamics`.

| Node | What it is | Key |
|---|---|---|
| `Compressor` | The feed-forward compressor: threshold, ratio, attack, release, makeup. | own or side-chain |
| `Gate` | A noise gate: threshold, attack, release, hold, range. | own or side-chain |
| `Expander` | A downward expander: the gate's controls and a ratio. | own or side-chain |
| `UpwardCompressor`, `UpwardExpander` | Lift the levels under (or over) a threshold: threshold, ratio, attack, release, makeup, range. | own or side-chain |
| `Limiter` | A lookahead limiter, sample-peak or true-peak: threshold, ceiling, release. The lookahead is its latency. | the signal |
| `Brickwall` | A hard clip at a ceiling. | the signal |
| `TransientShaper` | A gain from a fast and a slow envelope: attack and sustain amounts. | the signal |
| `Leveller` | A gain to a target short-term loudness: target, boost, cut, gate, attack, release. | the signal |
| `DynamicEq` | A bell whose gain follows the level of its band, downward or upward: centre, quality, threshold, ratio, attack, release, range. | own or side-chain |
| `Multiband` | A compressor for each band of a Linkwitz-Riley crossover: the splits, and for each band threshold, ratio, attack, release, makeup. | the band |
| `EnvelopeFilter` | A low-pass, band-pass or high-pass whose cutoff follows the level: base, depth, quality, attack, release. | the signal |

Each control is a cell the app writes through the node's controls struct (`GateControls`, `LimiterControls`, and so on) and a mono
control input that the node always declares. The value on the input is added to the cell as an offset (decibels for a threshold,
a makeup, a range or a ceiling, octaves for a ratio, a time or a frequency, as `tutti-nodes-control` defines), and an unwired input
adds nothing. A node whose key is `Key::SideChain` declares a second audio input of the signal's map, after the signal's, that
only a side-chain node has; a key with nothing on it is silence.

The compressor, the gate, the expander and the two upward nodes can read their key through a filter, chosen when they are built
(`with_key_filter`, a high-pass or a band-pass of `KeyFilterKind`, with a cutoff and a quality, each a cell and a control input
after the node's own). The signal is not filtered. A de-esser is a `Compressor` on its own signal with a band-pass. The dsp's
figure for the filter's ring, which the node's tail counts, assumes a key within full scale.

The ports of every node are, in this order: the signal input, the key input (with a side-chain only), the control inputs in the
order the controls struct lists them, and the signal output. The documentation of each type gives them, with the units and ranges
of the controls, the latency and when the node reports idle.

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_dynamics::{Gate, Key};
use tutti_units::Db;

let (mut gate, controls) = Gate::<f32>::new(ChannelMap::STEREO, Key::SideChain);
controls.threshold.store(Db::new(-35.0));

let (declaration, _processor) = prepare_alone(&mut gate, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 7);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

The control inputs of the levels, times, ranges and amounts are added to their controls at every frame, and those of the envelope
filter's base, depth and quality, the dynamic equalizer's centre and quality and the multiband's splits every 8th frame. The cells and
the ratios are read every 16 frames from frame 0 of the graph's outputs, so the output is the same bits whatever the renderer's block
length. A node reports
idle once its inputs have been silent for the runner's tail (`tail(Idle::FLOOR)`) and clears the runner's state in that call, except
where a gain rests away from 0 dB (the upward nodes that lift silence, a gate that opens on silence or rests part open, an upward
band that lifts it and a leveller whose gain is cut): those report once the runner says it is at rest (`is_at_rest`) and keep their
state, which is where the silence leaves it. The multiband reports once its crossover (whose tail the dsp reads from the poles of its sections) and its band gains have rung out. A write to any cell wakes a skipped node (`Processor::wakes`): it moves on by the frames skipped, then reads the cell, and plays as a node called all along does. A node does not clear, or report, while a ramp is going that the clear would cut short or that nothing moves over skipped frames.

The crate adapts algorithms to the node interface and holds no algorithm of its own.

The `serde` feature adds `Serialize` and `Deserialize` to the settings an app saves: `Key`, `KeyFilterKind`, `Detection`, and the settings of `tutti-dsp-dynamics`.
