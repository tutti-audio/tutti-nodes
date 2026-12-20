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

Both controls are clamped where the filter reads them, after the offset: the cutoff to 20 Hz up to 0.499 of the sample rate it is prepared for, the resonance to 0.01 up to 1000. While both control inputs read silence the filter is retargeted once per block and the dsp `Filter` ramps to the cell values; otherwise it is retargeted every 16 frames at the control input's value. The node reports idle once the signal and both control inputs have been silent for the filter's tail.

The crate adapts an algorithm to the node interface and holds no algorithm of its own.
