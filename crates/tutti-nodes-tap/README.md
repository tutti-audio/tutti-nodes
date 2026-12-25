# tutti-nodes-tap

Tap nodes for the tutti graph: nodes with no output that copy what reaches them into a ring the app drains.

| Node | What it does | Ports, in order |
|---|---|---|
| `AudioTap<F>` | Copies its input into a ring, every frame stamped with the output frame it comes out at; a full ring refuses the newest frames and counts them. It is the recorder: a recording lands where it was played. | signal |
| `EventTap<F>` | Copies the events at its input into a ring with the output frame of each; a full ring refuses the newest events and counts them. | event input |

`new` returns the node and a reader. The reader's `pull` answers `Ready`, `Starved` (nothing now) or `Ended` (the node is gone),
never waits, and an audio read says where its frames start and how many output frames lie between it and the read before. A tap
never reports idle. `EventTap::with_notify` wakes an app that waits for events.

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_tap::AudioTap;
use tutti_units::Samples;

let (mut tap, reader) = AudioTap::<f32>::new(ChannelMap::STEREO, Samples::new(4096));
let (declaration, _processor) = prepare_alone(&mut tap, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 1);
assert_eq!(reader.losses().lost, 0);
# Ok::<(), tutti_graph_node::PrepareError>(())
```
