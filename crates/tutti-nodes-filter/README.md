# tutti-nodes-filter

Filter nodes for the tutti graph.

`Svf<F>` is the trapezoidal state-variable filter of `tutti-dsp-section` as a node. Its response (low-pass, high-pass, band-pass, constant-skirt band-pass, notch or all-pass) and its width (a `ChannelMap`) are chosen when it is built, and it has two controls, the cutoff (`Param<Hz>`) and the resonance (`Param<Q>`). Each control is a cell the app writes through `SvfControls` and a mono control input that the node always declares; the value on the input is added to the cell as an offset (octaves for the cutoff, linear for the resonance, as `tutti-nodes-control` defines), and an unwired input adds nothing.

The ports are, in this order: the signal input, the cutoff control input, the resonance control input, and the signal output.

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::{Node, RenderConfig};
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

let (declaration, _processor) = filter.prepare(&RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 3);
assert_eq!(declaration.audio_outputs().len(), 1);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

Both controls are clamped where the filter reads them, after the offset, to the ranges of the dsp design: the cutoff to `MIN_CUTOFF` (20 Hz) up to the upper edge of `Svf::cutoff_range` at the sample rate it is prepared for (0.499 of the rate), the resonance to `Svf::MIN_Q` up to `Svf::MAX_Q` (0.01 to 1000). The filter is aimed every 16 frames (`GRID`) at the control inputs' values, counted from frame 0 of the graph's outputs, so the output is the same bits whatever the renderer's block length, and the design is made again only when a value moved. The node reports idle once the signal and both control inputs have been silent for the filter's tail (`Filter::tail`).

The crate adapts an algorithm to the node interface and holds no algorithm of its own.
