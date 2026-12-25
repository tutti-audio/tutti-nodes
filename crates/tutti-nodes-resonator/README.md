# tutti-nodes-resonator

Resonator and string nodes for the tutti graph: a signal drives each, and it rings.

| Node | What it does | Ports, in order |
|---|---|---|
| `ModalResonator<F>` | A bank of damped modes the input strikes: bars, plates, drums. | excitation, frequency and decay control inputs, output |
| `FormantFilter<F>` | Five parallel band-passes at a voice's vowel formants, morphing between two vowels. | source, mix control input, output |
| `PickComb<F>` | The comb of a pluck's position, in front of a string. | excitation, frequency and position control inputs, output |
| `PluckedString<F>` | A Karplus-Strong string. | excitation, frequency, decay (and, asked for, high decay time) control inputs, output |
| `WaveguideString<F>` | Two travelling waves between nut and bridge, excited and read at chosen positions. | excitation, frequency, decay, excitation and pickup position (and, asked for, high decay time) control inputs, output |
| `BowedString<F>` | A waveguide string under a bow, built for the pitch range its constructor takes and oversampled as far as that asks; it declares that latency. Its output is the force on the bridge, with no body; `with_loss` sets what the upper partials lose (`BowedLoss`, a cello's string's by default). | bow velocity, frequency, decay, bow position, force and capture control inputs, output |
| `PianoNote<F>` | One note of a piano: one to three stiff strings on a bridge, struck by a felt hammer, built for a pitch range and oversampled as far as that asks; it declares that latency. A frame above 0 after one that is not is a strike, at that speed in m/s; the output is the bridge force in newtons. | strike, pitch, three detune, impedance, decay, high decay, position, bridge, mass, stiffness, exponent, hysteresis and relaxation control inputs, output |
| `Clarinet<F>` | A reed and a cylindrical bore. | mouth pressure, frequency, closure and reflection control inputs, output |
| `Flute<F>` | An air jet and an open bore. | mouth pressure, frequency, jet ratio, jet offset and noise control inputs, output |
| `Brass<F>` | A lip reed on a bore, set by the note and which harmonic of the bore it is, with a bend of the lips; built for a range of notes and oversampled as far as that asks; it declares that latency. | mouth pressure, pitch, lip offset, damping and reflection control inputs, output |
| `DoubleReed<F>` | A double reed on a conical bore, built for a pitch range. | mouth pressure, frequency, aperture, recovery, apex and loss control inputs, output |

## What a resonator stores

`PluckedString`, `WaveguideString`, `BowedString`, `Clarinet`, `Flute`, `Brass`, `DoubleReed` and `PianoNote` ask their dsp how long the sound they store can still be heard (`tail_now`), and drop it once it cannot reach the floor, far sooner than the ring-out after the loudest input would have passed. The floor is `Idle::FLOOR` (-120 dB) taken as an absolute amplitude of the output, 1e-6 where an output of 1.0 is full scale (a force of 1 µN for the piano, whose output is in newtons). A node asks once its signal input has been exact zeros for a step of the control grid, and at frames of the graph's outputs at least a largest block apart, so a block asks once at most and the output does not depend on where the blocks are cut.

The signal input is mono, but for `ModalResonator` and `FormantFilter`, which run every channel of their map.

```rust
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_resonator::PluckedString;
use tutti_units::{Hz, Seconds};

let (mut string, controls) = PluckedString::<f32>::new(Hz::new(220.0), Seconds::new(2.0));
controls.frequency.store(Hz::new(330.0));

let (declaration, _processor) = prepare_alone(&mut string, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 3);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

The crate adapts algorithms of `tutti-dsp-synthesis` and `tutti-dsp-waveguide` to the node interface and holds none of its own.
