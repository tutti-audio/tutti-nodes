# tutti-nodes-oscillator

An oscillator node for the tutti graph.

`Oscillator<F>` is the band-limited oscillator of `tutti-dsp-oscillator` (sine, saw, square or triangle, chosen when it is built) as a source node with one mono output. Its two controls are the frequency (`Param<Hz>`) and the amplitude (`Param<Amplitude>`, a linear gain). Each is a cell the app writes through `OscillatorControls` and a mono control input that the node always declares; the value on the input is added to the cell as an offset (octaves for the frequency, decibels for the amplitude, as `tutti-nodes-control` defines), and an unwired input adds nothing.

The ports are, in this order: the frequency control input, the amplitude control input, and the output.

```rust
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
use tutti_units::{Amplitude, Hz};

let (mut osc, controls) = Oscillator::<f32>::new(
    OscillatorWave::Sine,
    Hz::new(440.0),
    Amplitude::new(0.5).unwrap(),
);
// An app moves the frequency through the cell, from any thread.
controls.frequency.store(Hz::new(880.0));

let (declaration, _processor) = osc.prepare(&RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 2);
assert_eq!(declaration.audio_outputs().len(), 1);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

The control inputs are read at every frame, so a modulator wired to the frequency input at audio rate is frequency modulation, and a +1 on it plays an octave above the cell. At an amplitude of exactly zero, with nothing on the amplitude input, the node writes silence and marks its output silent. It never reports idle, because the renderer would skip an idle node until an input has sound, and a write to the amplitude cell is not an input.

The crate adapts an algorithm to the node interface and holds no algorithm of its own.
