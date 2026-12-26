# tutti-nodes-meter

Meter nodes for the tutti graph: each reads a signal, has no audio output and publishes its readings as cells an app reads from
any thread, every reading stamped with the output frame it is current at.

| Node | What it reads | Ports, in order | Readings |
|---|---|---|---|
| `LevelMeter<F>` | The peak (instant attack, 20 dB in 1.7 s fall) or the RMS (300 ms rise, as a VU meter) of every channel, in dB relative to full scale. | signal, time control input | one `Reading<Db>` for each channel |
| `LoudnessMeter<F>` | ITU-R BS.1770-5 loudness over the speakers of a sound system: momentary, short-term, gated integrated, loudness range. | signal | `momentary`, `short_term`, `integrated`, `range` (LUFS or LU), and the true peak of each channel (dB TP) |
| `TruePeakMeter<F>` | The true peak of BS.1770-5 Annex 2 (4 times oversampled), kept until reset, in dB TP. | signal | the true peak of each channel and `peak`, the largest of them |
| `StereoMeter<F>` | The correlation, balance, mid level and side level of two channels, read from their smoothed mean products. | signal, time control input | `correlation`, `balance` (`Reading<Bipolar>`), `mid`, `side` (`Reading<Db>`) |

A meter has no output because the graph runs a node with no outputs every block and one source reaches any number of sinks, so a
meter is wired beside the path it measures. It never reports idle: the stamp of each block is how a reader tells a quiet signal
from a stalled graph.

A `Reading<Q>` is a quantity (a level, a value from -1 to 1), exactly as measured, and the output frame at the end of the block it
was taken in. A `Readout<Q>` copies the pair whole from a `tutti_rt_seqlock` cell the node writes without waiting, so a reader never
sees a level with another reading's frame.
An app compares the frame with the one the session is playing and delays what it shows by the difference. Each node's `new`
returns the node and its controls, whose `readings` field holds what it publishes; clones share the cells.

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_meter::{Level, LevelMeter};

let (mut meter, controls) = LevelMeter::<f32>::new(ChannelMap::STEREO, Level::Peak);
let (declaration, _processor) = prepare_alone(&mut meter, &RenderConfig::default())?;
assert!(declaration.audio_outputs().is_empty());
// Before the first block there is nothing to read; afterwards `value()` is the level and `frame()` its stamp.
assert_eq!(controls.readings.channel(0).and_then(|r| r.value()), None);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

The crate adapts algorithms to the node interface and holds no algorithm of its own.

The `serde` feature adds `Serialize` and `Deserialize` to the settings an app saves: `Level`.
