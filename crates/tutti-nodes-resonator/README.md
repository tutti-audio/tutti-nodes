# tutti-nodes-resonator

Resonator nodes for the tutti graph: a signal drives each, and it rings.

| Node | What it does | Ports, in order |
|---|---|---|
| `ModalResonator<F>` | A bank of damped modes the input strikes: bars, plates, drums. | excitation, frequency and decay control inputs, output |
| `FormantFilter<F>` | Five parallel band-passes at a voice's vowel formants, morphing between two vowels. | source, mix control input, output |

Both run every channel of their map.

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_resonator::{FormantFilter, Voice, Vowel};

let (mut choir, controls) = FormantFilter::<f32>::new(ChannelMap::STEREO, Voice::Alto, Vowel::A);
controls.toward.store(Vowel::O);

let (declaration, _processor) = prepare_alone(&mut choir, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 2);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

The crate adapts algorithms of `tutti-dsp-synthesis` to the node interface and holds none of its own.

The `serde` feature adds `Serialize` and `Deserialize` to the settings an app saves: `Voice`, `Vowel`, and the modes of `tutti-dsp-synthesis`.
