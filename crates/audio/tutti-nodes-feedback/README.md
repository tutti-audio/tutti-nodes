# tutti-nodes-feedback

A feedback loop for the tutti graph, which refuses a cycle: a send node and a return node around one ring.

| Node | What it does | Ports, in order |
|---|---|---|
| `FeedbackSend<F>` | Writes its input into the ring. | signal input |
| `FeedbackReturn<F>` | Plays what the send was given `delay` frames earlier. | signal output |

`feedback(map, delay)` makes the two together. Wire the return's output to whatever is to hear the loop and wire that back, through
any nodes, to the send's input; the graph sees no cycle because nothing connects the send to the return.

The ring holds `2 * delay` frames of every channel, starting with silence. The return reads the frames `delay` behind the send's
writes of the same block, so the two ranges never share a sample when the largest block is at most `delay`: either node may run
first, or both at once on two threads, and the output is the same bits. `prepare` refuses a delay shorter than the graph's
largest block with `DelayShorterThanBlock`.

If the two halves are called a different number of times, as when one is removed, the half that finds the other out of step
skips its work (the return writes silence) and adds one to a count of lost blocks, `losses()`.

A half is prepared again once its previous processor is dropped (the graph restarts with a new configuration whose largest block is still at most `delay`); until then `prepare` refuses with `PreviousProcessorAlive`. The return's `prepare` fills the ring with silence, so the pair's delay starts over, and the drop of a processor is a flag store, never a free.

The delay is musical, not processing: the latency is none. Neither node reports idle.

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_feedback::feedback;
use tutti_units::Samples;

let (mut send, mut back) = feedback::<f32>(ChannelMap::STEREO, Samples::new(512));
let config = RenderConfig::default();
let (send_ports, _processor) = prepare_alone(&mut send, &config)?;
let (back_ports, _processor) = prepare_alone(&mut back, &config)?;
assert_eq!(send_ports.audio_outputs().len(), 0);
assert_eq!(back_ports.audio_inputs().len(), 0);
# Ok::<(), tutti_graph_node::PrepareError>(())
```
