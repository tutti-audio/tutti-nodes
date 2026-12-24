# tutti-nodes-modulation

Modulation sources for the tutti graph: an LFO, free-running or tempo-synced, an envelope follower and an automation. Each gives a control signal, a mono audio output to be wired into a control input, scaled by a gain node where its depth is set.

`Lfo<F>` plays a wave of `tutti-dsp-oscillator`'s `LfoWave` (sine, triangle, square, saws, sample-and-hold, smooth random) in `-1..=1` at a rate in hertz. The wave is chosen when it is built and the rate is a cell (`LfoControls`) with a control input. `Lfo::synced` locks the wave to the song position of a published transport (`tutti_timeline::Transport`) instead: a cycle of a length in beats (`SyncedLfoControls`) starts on each line of the transport's grid, a loop wrap or a seek takes the phase with it, and a stopped transport holds it. A synced node has no control input. `EnvelopeFollower<F>` follows the peak level of its input, the loudest channel, with an attack and a release time (`EnvelopeFollowerControls`), over the peak detector of `tutti-dsp-dynamics`.

`Automation<F>` plays a `BreakpointCurve` (breakpoints on the beat timeline with a `Law` from each to the next) against the song position of a published transport, at every frame: the automation of a control. Its values are offsets in the kind of the control input they are wired into, over the value of the control's cell. A curve published through `AutomationControls` is swapped whole. `AutomationRecorder` records a control signal as such breakpoints: it gives an `AudioTap` to wire the signal into and, while the transport plays, takes a point every period from what the tap copied, for `BreakpointCurve::try_from` and `simplify`.

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_modulation::{EnvelopeFollower, Lfo, LfoWave};
use tutti_units::{Hz, Seconds};

let (mut lfo, rate) = Lfo::<f32>::new(LfoWave::Triangle, Hz::new(0.5));
rate.rate.store(Hz::new(2.0));
let (declaration, _processor) = prepare_alone(&mut lfo, &RenderConfig::default())?;
assert_eq!(declaration.audio_outputs().len(), 1);

let (mut follower, _controls) =
    EnvelopeFollower::<f32>::new(ChannelMap::STEREO, Seconds::new(0.005), Seconds::new(0.2));
let (declaration, _processor) = prepare_alone(&mut follower, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 3);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

An LFO reports idle only where its wave stands still (a rate of 0, or a stopped transport for a synced one), and an automation only while its transport is stopped. The follower reports idle once its input has been silent for the frames its release takes to fall to -120 dB.

The crate adapts algorithms to the node interface and holds no algorithm of its own.
