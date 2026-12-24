# tutti-nodes-resonator

Resonator and string nodes for the tutti graph: a signal drives each, and it rings.

| Node | What it does | Ports, in order |
|---|---|---|
| `ModalResonator<F>` | A bank of damped modes the input strikes: bars, plates, drums. | excitation, frequency and decay control inputs, output |
| `FormantFilter<F>` | Five parallel band-passes at a voice's vowel formants, morphing between two vowels. | source, mix control input, output |
| `PickComb<F>` | The comb of a pluck's position, in front of a string. | excitation, frequency and position control inputs, output |
| `PluckedString<F>` | A Karplus-Strong string. | excitation, frequency, decay and stretch control inputs, output |
| `WaveguideString<F>` | Two travelling waves between nut and bridge, excited and read at chosen positions. | excitation, frequency, decay, excitation and pickup position control inputs, output |
| `BowedString<F>` | A waveguide string under a bow, built for the pitch range its constructor takes and oversampled as far as that asks; it declares that latency. | bow velocity, frequency, decay, bow position, pickup, force and capture control inputs, output |
| `Clarinet<F>` | A reed and a cylindrical bore. | mouth pressure, frequency, closure and reflection control inputs, output |
| `Flute<F>` | An air jet and an open bore. | mouth pressure, frequency, jet ratio, reflection and noise control inputs, output |
| `Brass<F>` | A lip reed on a bore, set by the note and which harmonic of the bore it is, with a bend of the lips; built for a range of notes and oversampled as far as that asks; it declares that latency. | mouth pressure, pitch, lip offset, damping and reflection control inputs, output |
| `DoubleReed<F>` | A double reed on a conical bore, built for a pitch range. | mouth pressure, frequency, aperture, recovery, apex and loss control inputs, output |

The signal input is mono, but for `ModalResonator` and `FormantFilter`, which run every channel of their map.

```rust
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_resonator::PluckedString;
use tutti_units::{Hz, Seconds};

let (mut string, controls) = PluckedString::<f32>::new(Hz::new(220.0), Seconds::new(2.0));
controls.frequency.store(Hz::new(330.0));

let (declaration, _processor) = prepare_alone(&mut string, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 4);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

The crate adapts algorithms of `tutti-dsp-synthesis` and `tutti-dsp-waveguide` to the node interface and holds none of its own.
