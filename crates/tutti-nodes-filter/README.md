# tutti-nodes-filter

Filter nodes for the tutti graph. Each is a node over a runner of `tutti-dsp-section`, `tutti-dsp-analog-filter`, `tutti-dsp-recursive-design` `tutti-dsp-delay-line` or `tutti-dsp-dynamics`, of a width (a `ChannelMap`) and a kind chosen when it is built, with one `Param` cell for each control and a mono control input for each cell.

| Node | What it is | Controls (cell, offset of its control input) |
|---|---|---|
| `Svf` | the trapezoidal state-variable filter: low-pass, high-pass, band-pass, constant-skirt band-pass, notch or all-pass | cutoff (octaves), resonance `Q` (linear) |
| `Ladder` | the four-stage Moog ladder: 12 or 24 dB low-pass or high-pass, linear or saturating | cutoff (octaves), resonance (linear), drive (linear) |
| `DiodeLadder` | the four-element diode ladder, linear or `tanh` | cutoff, resonance, drive |
| `SallenKey` | the two-pole Sallen-Key filter: low-pass, band-pass or high-pass, linear or `asinh` | cutoff, resonance, drive |
| `Cut` | a Butterworth, Chebyshev I or II, elliptic or Linkwitz-Riley low-pass or high-pass of a chosen order | cutoff |
| `EqBand` | a parametric band: peak, low shelf or high shelf | frequency (octaves), `Q`, gain (decibels) |
| `Bell` | the bell whose gain at DC, the centre and Nyquist matches the analog bell | centre, `Q`, gain |
| `Tilt` | a first-order tilt pivoting about a centre | centre, gain |
| `GraphicEq` | ten octave or thirty-one third-octave bells at the ISO 266 centres | the gain of each band |
| `Crossover` | a Linkwitz-Riley band tree of two to six bands, an output for each band | the frequency of each split |
| `DcBlocker` | `(1 - z^-1) / (1 - R z^-1)` | corner |
| `Slew` | a one-pole smoother with a time to rise and one to fall, over the follower of `tutti-dsp-dynamics` | rise (octaves), fall (octaves) |
| `Comb` | a feedforward or feedback comb of a delay in frames | gain, and for a feedback comb the damping of its loop |

The ports of a node are, in this order, the signal input, the control inputs in the order of the table, and the signal output (an output for each band for `Crossover`). Each node's rustdoc says its ports, its ranges, its latency and its idle behaviour. Every cutoff, centre, corner and split control reads at least `MIN_CUTOFF` (20 Hz) and at most 0.499 of the sample rate; the other ranges are the dsp's, the drive's among them (`MIN_DRIVE` to `MAX_DRIVE`, 0 to 1000). Every design is the dsp's clamped one, so no value of a control or of an input refuses a design and a node keeps no earlier design to fall back on. A tail is the dsp's bound for every input of a peak, one of a single sign included. While a filter's coefficients are moving to a new design the dsp states no tail (`Tail::Unknown`), so a node over a `Filter` does not report idle until the ramp has arrived. A node over a `Filter`, a `SeriesFilter` or the crossover also reports once every state is exactly 0, which is all that ends the ring of a `DiodeLadder` with `tanh` saturation: the dsp states no tail for it. The crossover and the multiband report idle by the tail of their crossover design, which the dsp reads from the poles.

`Svf` as an example:

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_filter::{Response, Svf};
use tutti_units::{Hz, Q};

let (mut filter, controls) = Svf::<f32>::new(
    ChannelMap::STEREO,
    Response::LowPass,
    Hz::new(1_000.0),
    Q::BUTTERWORTH,
);
// An app moves the cutoff through the cell, from any thread.
controls.cutoff.store(Hz::new(2_000.0));

let (declaration, _processor) = prepare_alone(&mut filter, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 3);
assert_eq!(declaration.audio_outputs().len(), 1);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

The two controls of `Svf` are clamped where the filter reads them, after the offset, to the ranges of the dsp design: the cutoff to `MIN_CUTOFF` (20 Hz) up to the upper edge of `Svf::cutoff_range` at the sample rate it is prepared for (0.499 of the rate), the resonance to `Svf::MIN_Q` up to `Svf::MAX_Q` (0.01 to 1000). The filter is aimed every 16 frames (`GRID`) at the cells' values, counted from frame 0 of the graph's outputs, and the design is made again only when a value moved. The control inputs are added by the dsp's `ModulatedSvf`, which reads them every 8 frames of the graph's outputs, so the output is the same bits whatever the renderer's block length; an input may take the cutoff under the 20 Hz of the cell, down to the dsp's 1 Hz. The node reports idle once the signal and both control inputs have been silent for the filter's tail (`ModulatedSvf::tail`), or once every state is exactly 0. A write to a cell wakes a skipped node, of this crate's every kind, and it then plays as one called all along does.

The crate adapts an algorithm to the node interface and holds no algorithm of its own.

The `serde` feature adds `Serialize` and `Deserialize` to the settings an app saves: `Response`, `BandShape`, and the designs of `tutti-dsp-recursive-design` and the
ladder's of `tutti-dsp-analog-filter`.
