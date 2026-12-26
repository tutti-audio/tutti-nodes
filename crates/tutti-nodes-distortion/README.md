# tutti-nodes-distortion

Distortion nodes for the tutti graph.

| Node | What it does | Ports, in order |
|---|---|---|
| `Waveshaper<F>` | A curve of `tutti-dsp-nonlinear` (`tanh`, `atan`, softsign, the hard clip, a fold, a staircase) at a drive (`Param<Drive>`, from 0 up to the dsp's `WaveshaperControls::MAX_DRIVE`), with the antialiasing order of its `Waveshape`. | signal, drive control input, output |
| `DiodeClipper<F>` | The resistor, capacitor and antiparallel diodes of Yeh, Abel and Smith, with a cutoff (`Param<Hz>`) and a drive (`Param<ClipperDrive>`, -60 to +60 dB). | signal, cutoff control input, drive control input, output |
| `TubeStage<F>` | A 12AX7 gain stage with its coupling capacitor, with a drive (`Param<TubeDrive>`, -60 to +30 dB). | signal, drive control input, output |
| `Hysteresis<F>` | The Jiles-Atherton model of magnetic hysteresis of a material chosen when it is built, with a drive (`Param<HysteresisDrive>`, -24 to +18 dB). | signal, drive control input, output |
| `Quantizer<F, I>` | A requantizer to the sample format `I` (`i16` by default), with seeded dither and noise shaping, and a count of the clipped samples. It has no controls. | signal, output |
| `BitCrusher<F>` | A sample-and-hold of a hold (`Param<HoldFactor>`, in frames) and a requantizer of a depth (`Param<BitDepth>`, 1 to 32 bits). | signal, depth control input, hold control input, output |

The first four take an optional oversampling factor when they are built (`Option<OversamplingFactor>`: `None` runs at the graph's rate). With one the dsp runner works at the factor times the rate, between the up- and down-sampling halves of the half-band oversampler of `tutti-dsp-fir`, and the node's latency is the round trip of that oversampler. The bit crusher has none: its aliasing is the effect. The quantizer has no oversampler either.

Each control is a cell the app writes through the node's `*Controls` struct and a mono control input that the node always declares; the value on the input is added to the cell as an offset in the cell's own unit (octaves for a frequency, a drive or a hold, decibels or bits added), and an unwired input adds nothing.

```rust
use tutti_buffers::ChannelMap;
use tutti_dsp_nonlinear::{Curve, Waveshape};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_distortion::{OversamplingFactor, Waveshaper};
use tutti_units::Drive;

let (mut shaper, controls) = Waveshaper::<f32>::new(
    ChannelMap::STEREO,
    Waveshape::new(Curve::Tanh),
    Some(OversamplingFactor::X2),
);
// An app moves the drive through the cell, from any thread.
controls.drive.store(Drive::new(4.0));

let (declaration, _processor) = prepare_alone(&mut shaper, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 2);
assert_eq!(declaration.audio_outputs().len(), 1);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

The waveshaper reads its drive at every frame, because the dsp `Waveshaper` takes it per frame. The circuits and the crusher are aimed every 16 frames (`GRID`) at the control inputs' values, counted from frame 0 of the graph's outputs, so the output is the same bits whatever the renderer's block length. A node reports idle once its signal and control inputs have been silent for its tail: a memoryless waveshaper without oversampling at once, the circuits for the dsp's ring-out to 120 dB, the crusher for its hold, the hysteresis stage never (the remanence holds for ever), and the quantizer at once with neither dither nor noise shaping and never with either.

The circuits are designed in chunks of 16 frames of their rate, and the crusher holds for a count of frames; both are counted from frame 0 of the graph's outputs, over the frames a node is not called for. A write to a cell wakes a skipped node, which moves those counts on before it reads the cell, so it plays as one called all along does. A node first called past frame 0 aims at the cells on that frame and reads a control input from the next multiple of 16.

The crate adapts algorithms to the node interface and holds no algorithm of its own.

The `serde` feature turns on `Serialize` and `Deserialize` of the settings of the crates below that this one takes.
