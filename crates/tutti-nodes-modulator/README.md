# tutti-nodes-modulator

Modulation effects for the tutti graph: nodes that change a signal by modulating it, over `tutti-dsp-modulator`. A node that makes a control signal (an LFO, an envelope) is in `tutti-nodes-modulation`.

The effects are a tremolo, an auto-pan, a ring modulator and a frequency shifter.

`Tremolo<F>` scales every channel by a gain that an LFO swings between 1 and `1 - depth`; `AutoPan<F>` places a stereo pair between left and right by an LFO under the equal-power law; `RingModulator<F>` multiplies the signal by a sine carrier; `FrequencyShifter<F>` moves every frequency of the signal by a shift in hertz, by single-sideband modulation. The tremolo and the auto-pan take their LFO wave when they are built, and every node but the auto-pan (which is stereo) takes its width, a `ChannelMap`.

Each control is a cell the app writes (`Param<U>`, through `TremoloControls`, `AutoPanControls`, `RingModulatorControls` or `FrequencyShifterControls`) and a mono control input that the node always declares. The value on the input is added to the cell: in octaves for a rate and a carrier frequency, and linearly for a depth and a shift in hertz, as `tutti-nodes-control` defines; an unwired input adds nothing. The ports are, in this order, the signal input, the control inputs in the order of the controls (the rate then the depth, the frequency, the shift), and the signal output.

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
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

let (declaration, _processor) = prepare_alone(&mut tremolo, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 3);
assert_eq!(declaration.audio_outputs().len(), 1);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

The cells are aimed every 16 frames (`GRID`), counted from frame 0 of the graph's outputs, and each control input is added to its cell's value at every frame, by the dsp's per-frame signals, so a source at audio rate modulates any of the controls. The output is the same bits whatever the renderer's block length. Each is clamped where the effect reads it, after the offset: a rate to plus or minus half the sample rate, a depth to `-1..=1`, a carrier frequency to `0..=` half the sample rate, a shift to plus or minus half the sample rate.

Each of the four reports idle like any other node: the tremolo, the auto-pan and the ring modulator in the first call whose inputs are all silent, the frequency shifter once its phase networks have rung out. The phase of the LFO or of the carrier runs with the frames, so a node moves it on by the frames that were skipped (the dsp's `advance`, from `Idle::start_block`) and honouring a report gives the same bits as dropping it. A write to a cell wakes a skipped node (`Processor::wakes`), which makes that move on the values it had before it reads the cell, so from the write's block on it plays as a node called all along does. The latency of each is none.

`Tremolo::synced` and `AutoPan::synced` lock the wave to the song position of a published transport (`tutti_timeline::Transport`) instead: a cycle of a length in beats (`division`, in `SyncedTremoloControls` and `SyncedAutoPanControls`) starts on each line of the transport's grid, a loop wrap or a seek takes the phase with it, and a stopped transport holds it. A synced node has no rate cell and no rate input.

The crate adapts algorithms to the node interface and holds no algorithm of its own.

The `serde` feature turns on `Serialize` and `Deserialize` of the settings of the crates below that this one takes.
