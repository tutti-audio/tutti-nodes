# tutti-nodes-synthesis

Synthesis source nodes for the tutti graph: each makes a stream from its controls alone.

| Node | What it does | Ports, in order |
|---|---|---|
| `Fm<F>` | A voice of up to six sine operators in frequency modulation, oversampled. | frequency, level, index and feedback control inputs, output |
| `Additive<F>` | A sum of sine partials below Nyquist. | frequency and level control inputs, output |
| `Vosim<F>` | Trains of squared-sine pulses, whose width places a formant. | fundamental, formant, decay and amplitude control inputs, output |
| `Fof<F>` | Formant-wave-function synthesis: a damped sine each period. | fundamental, formant, bandwidth, rise, duration and amplitude control inputs, output |
| `Grains<F>` | Grains of a recording under Hann windows. | density, length, position, pitch, position jitter and timing jitter control inputs, output |

None has a signal input or reports idle: a voice is shaped by an `Envelope` of `tutti-nodes-modulation` through a `Vca` of
`tutti-nodes-gain`. Every output is mono but `Grains`, which has the map it is given. `Fof` and `Grains` count the grains they
drop.

```rust
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_synthesis::{Additive, HarmonicSeries, PartialCount, Partials};
use tutti_units::{Amplitude, Hz};

let saw = Partials::harmonics(HarmonicSeries::Sawtooth, PartialCount::new(16).unwrap());
let (mut node, controls) = Additive::<f32>::new(saw, Hz::new(110.0));
controls.level.store(Amplitude::clamped(0.5));

let (declaration, _processor) = prepare_alone(&mut node, &RenderConfig::default())?;
assert_eq!(declaration.audio_outputs().len(), 1);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

The crate adapts generators of `tutti-dsp-synthesis` to the node interface and holds none of its own.

The `serde` feature turns on `Serialize` and `Deserialize` of the settings of the crates below that this one takes.
