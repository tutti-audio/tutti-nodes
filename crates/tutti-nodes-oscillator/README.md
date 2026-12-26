# tutti-nodes-oscillator

Source nodes for the tutti graph: nodes with no signal input whose output is a stream scaled by an amplitude.

| Node | Output | Controls (each a cell and a mono control input) |
|---|---|---|
| `Oscillator<F>` | the band-limited sine, saw, square or triangle of `tutti-dsp-oscillator` | frequency, amplitude |
| `MinBlepOscillator<F>` | a saw or square whose jumps are corrected with a minBLEP table the app builds | frequency, amplitude |
| `PulseOscillator<F>` | a band-limited pulse of a variable width | frequency, amplitude, width |
| `SyncedOscillator<F>` | a hard-synced sine, saw, square or triangle: a master resets the wave | master, slave, amplitude |
| `MinBlepSynced<F>` | a hard-synced saw or square with a minBLEP at the reset, over the app's table | master, slave, amplitude |
| `WavetableOscillator<F>` | a shared, band-limited `Wavetable` of single-cycle waveforms of `tutti-dsp-synthesis` | frequency, amplitude, position |
| `Noise<F>` | white, pink, brown, blue or violet noise of `tutti-dsp-noise` from a seed | amplitude |
| `Chaos<F>` | a logistic or Henon map or a Lorenz or Rossler flow of `tutti-dsp-chaos`, one step a sample; a refused change of the coefficients and an orbit put back are counted | amplitude, the system's coefficients |

The frequencies are `Param<Hz>` and the amplitude a `Param<Amplitude>`, a linear gain; the position and the width are
`Param<Normalized>`. The master of a hard-synced node is a frequency and not a signal, since the dsp keeps its phase.
Each is a cell an app writes through the node's `*Controls` and a mono control input that the node always declares; the value on
the input is added to the cell as an offset (octaves for the frequency, decibels for the amplitude, linear for the position, the width and a chaos
coefficient, as
`tutti-nodes-control` defines), and an unwired input adds nothing. The ports are, in this order, the control inputs in the order of
the table's controls and then the one mono output. A choice that is not a control (a wave, a table, a colour and a seed, a chaos
system and its start) is made when the node is built.

```rust
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
use tutti_units::{Amplitude, Hz};

let (mut osc, controls) = Oscillator::<f32>::new(
    OscillatorWave::Sine,
    Hz::new(440.0),
    Amplitude::new(0.5).unwrap(),
);
// An app moves the frequency through the cell, from any thread.
controls.frequency.store(Hz::new(880.0));

let (declaration, _processor) = prepare_alone(&mut osc, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 2);
assert_eq!(declaration.audio_outputs().len(), 1);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

The control inputs are read at every frame, so a modulator wired to a frequency input at audio rate is frequency modulation, and a
+1 on it plays an octave above the cell. A minBLEP table (`design_min_blep_table`, or `MinBlepTable::new` over a step of the app's own) and a wavetable (`Wavetable::new`) allocate and
transform, so the app builds them on its own thread and gives the node an `Arc`. At an amplitude of exactly zero, with nothing on
the amplitude input, a source writes silence, marks its output silent and leaves its stream where it was. It then reports idle,
and the renderer skips it until a control input has sound or one of its cells is written. At any other amplitude a source never reports.

## The minBLEP table

The `min-blep-design` feature, off by default, adds `design_min_blep_table`, which designs the table of a `MinBlepOscillator`
with the minimum-phase step design of `tutti-dsp-fir` (that crate's `fft` feature):

```rust
# #[cfg(feature = "min-blep-design")]
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use std::sync::Arc;
use tutti_dsp_fir::{MIN_BLEP_CROSSINGS, MIN_BLEP_OVERSAMPLING};
use tutti_nodes_oscillator::{MinBlepOscillator, MinBlepWave, design_min_blep_table};
use tutti_units::{Amplitude, Hz};

// The dsp's default entries to the sample and zero crossings on each side.
let table = Arc::new(design_min_blep_table(MIN_BLEP_OVERSAMPLING, MIN_BLEP_CROSSINGS)?);
let (_oscillator, _controls) = MinBlepOscillator::<f32>::new(
    MinBlepWave::Saw,
    table,
    Hz::new(440.0),
    Amplitude::new(0.5).unwrap(),
);
# Ok(())
# }
# #[cfg(not(feature = "min-blep-design"))]
# fn main() {}
```

The crate adapts an algorithm to the node interface and holds no algorithm of its own.

The `serde` feature adds `Serialize` and `Deserialize` to the settings an app saves: `ChaosSystem`, and the settings of the oscillators, noise and chaotic systems of
`tutti-dsp`.
