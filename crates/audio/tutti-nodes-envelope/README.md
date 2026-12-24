# tutti-nodes-envelope

The envelope node for the tutti graph: a gate and a trigger in, a level out.

| Node | What it does | Ports, in order |
|---|---|---|
| `Envelope<F>` | The delay, attack, hold, decay, sustain and release envelope of `tutti-dsp-synthesis`, one level per frame, 0 to 1. A `Vca` of `tutti-nodes-gain` applies it. | gate, trigger, delay, attack, hold, decay, sustain and release control inputs, output |

The gate and the trigger are audio inputs and nothing else: a frame at 0.5 or above is high. The stages are cells the app
writes through `EnvelopeControls`, each with a mono control input that adds to it; the curves and the pace are chosen when
the node is built.

```rust
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_envelope::Envelope;
use tutti_units::{Normalized, Seconds};

let (mut envelope, controls) = Envelope::<f32>::new(
    Seconds::new(0.01),
    Seconds::new(0.1),
    Normalized::new(0.5).unwrap(),
    Seconds::new(0.2),
);
controls.release.store(Seconds::new(1.0));

let (declaration, _processor) = prepare_alone(&mut envelope, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 8);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

The crate adapts an algorithm to the node interface and holds no algorithm of its own.
