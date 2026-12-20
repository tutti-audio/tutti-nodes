# tutti-nodes-modulator

Modulator nodes for the tutti graph: a tremolo, an auto-pan, a ring modulator and a frequency shifter, over `tutti-dsp-modulator`.

`Tremolo<F>` scales every channel by a gain that an LFO swings between 1 and `1 - depth`; `AutoPan<F>` places a stereo pair between left and right by an LFO under the equal-power law; `RingModulator<F>` multiplies the signal by a sine carrier; `FrequencyShifter<F>` moves every frequency of the signal by a shift in hertz, by single-sideband modulation. The tremolo and the auto-pan take their LFO wave when they are built, and every node but the auto-pan (which is stereo) takes its width, a `ChannelMap`.

Each control is a cell the app writes (`Param<U>`, through `TremoloControls`, `AutoPanControls`, `RingModulatorControls` or `FrequencyShifterControls`) and a mono control input that the node always declares. The value on the input is added to the cell: in octaves for a rate and a carrier frequency, and linearly for a depth and a shift in hertz, as `tutti-nodes-control` defines; an unwired input adds nothing. The ports are, in this order, the signal input, the control inputs in the order of the controls (the rate then the depth, the frequency, the shift), and the signal output.

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::{Node, RenderConfig};
use tutti_nodes_modulator::{LfoWave, Tremolo};
use tutti_units::{Bipolar, Hz};

let (mut tremolo, controls) = Tremolo::<f32>::new(
    ChannelMap::STEREO,
    LfoWave::Sine,
    Hz::new(5.0),
    Bipolar::new(0.5).unwrap(),
);
// An app moves the depth through the cell, from any thread.
controls.depth.store(Bipolar::new(1.0).unwrap());

let (declaration, _processor) = tremolo.prepare(&RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 3);
assert_eq!(declaration.audio_outputs().len(), 1);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

The controls are aimed every 16 frames (`GRID`) at the control inputs' values, counted from frame 0 of the graph's outputs, so the output is the same bits whatever the renderer's block length. The dsp takes a rate, a depth, a carrier frequency or a shift once per call and no signal per frame, so a control input is read at the grid and not at every frame. Each is clamped where the effect reads it, after the offset: a rate to plus or minus half the sample rate, a depth to `-1..=1`, a carrier frequency to `0..=` half the sample rate, a shift to plus or minus half the sample rate.

Each of the four reports idle like any other node: the tremolo, the auto-pan and the ring modulator in the first call whose inputs are all silent, the frequency shifter once its phase networks have rung out. The phase of the LFO or of the carrier runs with the frames, so the first call after a skip moves it on by the frames that were skipped (the dsp's `advance`, from `Idle::skipped`) and honouring a report gives the same bits as dropping it. The latency of each is none.

The crate adapts algorithms to the node interface and holds no algorithm of its own.
