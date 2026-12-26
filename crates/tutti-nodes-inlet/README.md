# tutti-nodes-inlet

Inlet nodes for the tutti graph: audio and events that a producer outside the graph writes into a ring, and an audio inlet that follows its producer's clock.

`Inlet<F>` plays the frames of its ring one for one. `Inlet::new(map, capacity, rate)` returns the node and the `InletWriter` the producer holds; `push` writes whole frames or none and, when the ring is full, returns them in a `PushError::Full`, refuses a view of another width than the inlet's with `PushError::Width` (both widths named, nothing written) and never waits. A block that finds fewer frames in the ring than it has plays silence for the rest and counts the missing frames as losses, which the writer reads. The ring is never resampled: a graph that runs at another rate than the one the inlet was made for is refused when the node is prepared, by `InletError::RateMismatch`.

```rust
use tutti_buffers::{ChannelMap, Interleaved};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_inlet::Inlet;
use tutti_units::{SampleRate, Samples};

let (mut inlet, mut writer) =
    Inlet::<f32>::new(ChannelMap::STEREO, Samples::new(4096), SampleRate::HZ_48000);
writer.push(Interleaved::new(&[0.1, -0.1, 0.2, -0.2], ChannelMap::STEREO.channels()).unwrap()).unwrap();

let (declaration, _processor) = prepare_alone(&mut inlet, &RenderConfig::default())?;
assert_eq!(declaration.audio_outputs().len(), 1);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

`FollowingInlet<F>` is the inlet for a producer whose clock is a little fast or slow against the graph's: a PI loop on the ring's fill (`FillController`, with the bandwidth of a `LoopBandwidth`) steers a sinc resampler, so the fill stays where it is and no frame is dropped or repeated while it plays. It plays silence until the ring has the target, then starts at the target's distance behind the newest frame, reads that first second without steering and keeps its mean fill, so the delay stays where the start put it, and does the same after the ring ran dry. The target covers a push of the producer and a whole output callback of the graph. It corrects drift only, within a `ClockRatio` of 1000 ppm either way (the loop's model holds to about 810 ppm of drift), at the same nominal rate as the graph. `FollowingInlet::new(map, capacity, rate, target)` returns the node, the writer and the `FollowReadings`: the ratio and the fill as gauges, the losses as a counter, and the lead (the fill the loop keeps and the resampler's delay), which the distance behind the producer is within a push and a callback of from the first frame played. A target under what a block reads is raised to it. A low-pass on the fill keeps the producer's pushes out of the ratio; the beat of a drifting producer's pushes against the blocks is slower than it and still moves the ratio.

Both audio inlets say which input frame they played at which output frame: `positions()` on the writer (and on the readings) gives an `InletPositions` to read from any thread, whose `latest()` is an `InletPosition` of the graph's output frame, the input frame there, counted in the frames the writer accepted (which `accepted()` reads) and with the resampler's delay taken in, and the ratio from there on. A ring too small to hold the target, the resampler's delay and the input of one block at the top of the band is refused when the node is prepared, with both figures.

`EventInlet` plays events (`Ump`) with the frame of the graph's outputs each is due at. It does no drift correction: the producer takes the frame from the graph's clock. A removed wire out of it, and its removal, give a Note Off for each note it played that has none, and then lift the damper, Sostenuto and Hold 2 pedals it left down.

None of the inlets reports idle: nothing in a ring can wake a skipped inlet. A ring has one reader at a time: a node can be prepared again once its previous processor is dropped.

The crate is the one that depends on `rubato`, the resampler behind `FollowingInlet`.

The `serde` feature adds `Serialize` and `Deserialize` to the settings an app saves: `LoopBandwidth`.
