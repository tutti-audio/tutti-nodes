# tutti-nodes-spatial

Spatial nodes for the tutti graph: nodes that place a source, widen a pair, delay and attenuate it by distance, and convert it between channel maps, over `tutti-dsp-spatial`.

| Node | What it does | Ports, in order |
|---|---|---|
| `Panner<F>` | A mono source between two speakers under a `PanLaw` chosen when it is built (`Param<Pan>`, -1 to 1). | source (mono), position control input, feeds (stereo) |
| `MidSide<F>` | A stereo pair to mid/side or back, as the `Conversion` says: `M = (L + R) / 2`, `S = (L - R) / 2`. | pair (stereo), pair (stereo) |
| `Width<F>` | The side of a pair scaled by a `Param<StereoWidth>` (0, the mono sum, up to 12). | pair (stereo), width control input, pair (stereo) |
| `Polarity<F>` | The sign of chosen channels flipped, of any `ChannelMap`. | signal, signal |
| `Distance<F>` | A source at a distance (`Param<Metres>`): delayed by the travel time, attenuated by the inverse-distance law, optionally low-passed by the air. | signal, distance control input, signal |
| `Vbap<F>` | A mono source panned to the speakers of a `SpeakerLayout` by vector base amplitude panning, widened by multiple-direction panning (`Param<Azimuth>`, `Param<Elevation>`, `Param<SpreadAngle>`). | source (mono), bearing, height and spread control inputs, one feed for each speaker |
| `AmbisonicEncoder<F>` | A mono source placed in an AmbiX field (ACN order, SN3D or N3D) at a bearing and a height. | source (mono), bearing and height control inputs, field |
| `AmbisonicRotator<F>` | A field turned: the front carried to a bearing and a height, after a roll (`Param<ArcDegrees>`). | field, bearing, height and roll control inputs, field |
| `AmbisonicDecoder<F>` | A field decoded to the speakers of a layout by sampling or all-round decoding (`Decoding`). | field, one feed for each speaker |
| `Hrtf<F>` (feature `fft`) | A mono source rendered for headphones through the measured responses of an `HrtfSet`, blended between the measured directions (`Param<Azimuth>`, `Param<Elevation>`). | source (mono), bearing and height control inputs, ears (stereo) |
| `Fold<F>` | A signal converted from one `ChannelMap` to another: the ITU-R BS.775 downmix and its upmix, a speaker layout into another, an ambisonic format into another. | signal, signal |

```rust
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_spatial::{PanLaw, Panner};
use tutti_units::Pan;

let (mut panner, controls) = Panner::<f32>::new(PanLaw::Sine, Pan::default());
// An app moves the position through the cell, from any thread.
controls.pan.store(Pan::LEFT);

let (declaration, _processor) = prepare_alone(&mut panner, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 2);
assert_eq!(declaration.audio_outputs().len(), 1);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

Each node that changes width declares its input and output maps explicitly, and the graph refuses a wire to a port of another width: the node never guesses what the app wired. A node that converts a width the app has not chosen does not exist; `Fold` is the node the app places where two maps differ.

Each control is a cell the app writes through the node's `*Controls` struct and a mono control input that the node always declares; the value on the input is added to the cell in the cell's own unit (`tutti-nodes-control`'s `Linear`: a pan position, a width, metres, degrees), and an unwired input adds nothing. A bearing, a height and a roll are in degrees, counter-clockwise from the front, and a bearing wraps.

Every node that has a control aims it every 16 frames (`GRID`) at the value of its control, counted from frame 0 of the graph's outputs, so the output is the same bits whatever the renderer's block length, and the dsp glides to the aim in 16 frames (the distance in the design's `glide` or at its `slew`, whichever is longer). A write to a cell wakes a skipped node. The first call after a skip moves the glide on by the frames skipped (the dsp's `advance`; `Hrtf`'s convolvers with it) before it reads a cell, so a node plays as one called all along; a first call past frame 0 takes its cells' values at once and reads the control inputs from the next multiple of 16. A node reports idle once its signal and control inputs are silent, whether or not a glide has arrived; `Distance` and `Hrtf` also wait for the dsp's tail. The others have no tail.

The ambisonic nodes are in the AmbiX convention, ACN order with SN3D or N3D scaling, as `tutti-dsp-spatial` states it. `Hrtf` is behind the `fft` feature, because its partitioned convolver needs std's FFT; the `HrtfSet` it renders is built by the app for the rate the graph runs at, and `prepare` refuses a set of another rate (`HrtfRateMismatch`).

The crate adapts an algorithm to the node interface and holds no algorithm of its own.

The `serde` feature adds `Serialize` and `Deserialize` to the settings an app saves: `Decoding`, and the settings of `tutti-dsp-spatial`.
