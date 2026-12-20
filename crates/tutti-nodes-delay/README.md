# tutti-nodes-delay

Delay nodes for the tutti graph.

`FeedbackDelay<F>` is the feedback delay of `tutti-dsp-delay-line` as a node, of a width (a `ChannelMap`) and a longest delay chosen when it is built. It has two controls, the time (`Param<Seconds>`) and the feedback (`Param<Feedback>`), each a cell the app writes through `FeedbackDelayControls` and a mono control input that the node always declares; the value on the input is added to the cell (seconds for the time, linear for the feedback, as `tutti-nodes-control` defines), and an unwired input adds nothing.

The ports are, in this order: the signal input, the time control input, the feedback control input, and the signal output. The output is the delayed signal alone; the blend with the dry input is the graph's mix.

```rust
use tutti_buffers::ChannelMap;
use tutti_dsp_delay_line::DelayTime;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_delay::FeedbackDelay;
use tutti_units::{Feedback, Seconds};

let (mut delay, controls) = FeedbackDelay::<f32>::new(
    ChannelMap::STEREO,
    DelayTime::new(Seconds::new(2.0)).unwrap(),
    Seconds::new(0.25),
    Feedback::new(0.5).unwrap(),
);
// An app moves the time through the cell, from any thread.
controls.time.store(Seconds::new(0.5));

let (declaration, _processor) = delay.prepare(&RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 3);
assert_eq!(declaration.audio_outputs().len(), 1);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

The line is allocated in `prepare` for the longest time the time control allows, the `max_delay` of the constructor (at most 10 s). The time is in seconds: a time that follows a tempo needs the transport, which a node does not read yet.

The crate adapts algorithms to the node interface and holds no algorithm of its own.
