# tutti-nodes-modulation

Modulation sources for the tutti graph: nodes that make control signals. A node that changes a signal by modulating it (a tremolo, a ring modulator) is in `tutti-nodes-modulator`.

The sources are an LFO, free-running or tempo-synced, an envelope follower, a gated envelope and an automation. Each gives a mono audio output to be wired into a control input, scaled by a gain node where its depth is set.

`Lfo<F>` plays a wave of `tutti-dsp-oscillator`'s `LfoWave` (sine, triangle, square, saws, sample-and-hold, smooth random) in `-1..=1` at a rate in hertz. The wave is chosen when it is built and the rate is a cell (`LfoControls`) with a control input. `Lfo::synced` locks the wave to the song position of a published transport (`tutti_timeline::Transport`) instead: a cycle of a length in beats (`SyncedLfoControls`) starts on each line of the transport's grid, a loop wrap or a seek takes the phase with it, and a stopped transport holds it. A synced node has no control input. `EnvelopeFollower<F>` follows the peak level of its input, the loudest channel, with an attack and a release time (`EnvelopeFollowerControls`), over the peak detector of `tutti-dsp-dynamics`.

`Envelope<F>` is the delay, attack, hold, decay, sustain and release envelope of `tutti-dsp-synthesis`, a level from 0 to 1 from a gate and a trigger signal; a `Vca` of `tutti-nodes-gain` applies it. The gate and the trigger are audio inputs and nothing else: a frame at 0.5 or above is high. The stages are cells the app writes through `EnvelopeControls`, each with a mono control input that adds to it; the curves and the pace are chosen when the node is built. Its ports are, in this order, the gate, the trigger, the control inputs of the delay, the attack, the hold, the decay, the sustain and the release, and the output.

`Automation<F>` plays a `BreakpointCurve` (breakpoints on the beat timeline with a `Law` from each to the next) against the song position of a published transport, at every frame: the automation of a control. Its values are offsets in the kind of the control input they are wired into, over the value of the control's cell. A curve published through `AutomationControls` is swapped whole. `AutomationRecorder` records a control signal as such breakpoints: it gives an `AudioTap` to wire the signal into and, while the transport plays, takes a point every period from what the tap copied, for `BreakpointCurve::try_from` and `simplify`.

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_modulation::{Envelope, EnvelopeFollower, Lfo, LfoWave};
use tutti_units::{Hz, Normalized, Seconds};

let (mut lfo, rate) = Lfo::<f32>::new(LfoWave::Triangle, Hz::new(0.5));
rate.rate.store(Hz::new(2.0));
let (declaration, _processor) = prepare_alone(&mut lfo, &RenderConfig::default())?;
assert_eq!(declaration.audio_outputs().len(), 1);

let (mut follower, _controls) =
    EnvelopeFollower::<f32>::new(ChannelMap::STEREO, Seconds::new(0.005), Seconds::new(0.2));
let (declaration, _processor) = prepare_alone(&mut follower, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 3);

let (mut envelope, controls) = Envelope::<f32>::new(
    Seconds::new(0.01),
    Seconds::new(0.1),
    Normalized::new(0.5).unwrap(),
    Seconds::new(0.2),
);
controls.release.store(Seconds::new(1.0));
let (declaration, _processor) = prepare_alone(&mut envelope, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 8);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

An LFO reports idle only where its wave stands still (a rate of 0, or a stopped transport for a synced one), and an automation only while its transport is stopped. The follower reports idle once its input has been silent for the frames its release takes to fall to -120 dB, and an envelope once its release has ended and its inputs are silent.

The crate adapts algorithms to the node interface and holds no algorithm of its own.

The `serde` feature turns on `Serialize` and `Deserialize` of the settings of the crates below that this one takes.
