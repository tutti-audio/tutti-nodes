# tutti-nodes-delay

Delay nodes for the tutti graph: a feedback delay, a chorus, a flanger, a vibrato and a phaser.

`FeedbackDelay<F>` is the feedback delay of `tutti-dsp-delay-line` as a node, of a width (a `ChannelMap`) and a longest delay chosen when it is built. It has two controls, the time (`Param<Seconds>`) and the feedback (`Param<Feedback>`), each a cell the app writes through `FeedbackDelayControls` and a mono control input that the node always declares; the value on the input is added to the cell (seconds for the time, linear for the feedback), frame by frame and with no ramp, so a time input at audio rate moves the read at audio rate, while a written cell still glides; an unwired input adds nothing.

The ports are, in this order: the signal input, the time control input, the feedback control input, and the signal output (a synced delay has no time control input). The output is the delayed signal alone; the blend with the dry input is the graph's mix.

```rust
use tutti_buffers::ChannelMap;
use tutti_dsp_delay_line::DelayTime;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_delay::FeedbackDelay;
use tutti_units::{Feedback, Seconds};

let (mut delay, controls) = FeedbackDelay::<f32>::new(
    ChannelMap::STEREO,
    DelayTime::new(Seconds::new(2.0)).unwrap(),
    Seconds::new(0.25),
    Feedback::new(0.5).unwrap(),
);
// An app moves the time through the cell, from any thread.
controls.time.store(Seconds::new(0.5));

let (declaration, _processor) = prepare_alone(&mut delay, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 3);
assert_eq!(declaration.audio_outputs().len(), 1);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

The line is allocated in `prepare` for the longest time the time control allows, the `max_delay` of the constructor (at most 10 s).

`FeedbackDelay::synced` makes the time a note value (the dsp's `NoteTimes`) at the tempo of a published transport (`tutti_timeline::Transport`) read at the frame the node's output comes out at. A tempo change glides the time as a written time does. Its one cell is the feedback (`SyncedFeedbackDelayControls`).

`SweptDelay<F>` is `tutti-dsp-time-varying-delay`'s `ModulatedDelay` as a node: a delay line read at a delay an oscillator sweeps, built as a `chorus` (a 50 ms line swept around 10 ms), a `flanger` (a 10 ms line swept around 1 ms) or from any `Sweep`. Its controls are the centre, the depth, the rate and the feedback. `Vibrato<F>` is the same line with no feedback and a swing in cents in place of the depth, so that its pitch swings by that much: its controls are the centre, the swing and the rate. A control input of either is added to its cell frame by frame and with no ramp, so a source at audio rate moves the read at audio rate. Their ports are the signal input, the control inputs in the order named, and the signal output. `Phaser<F>` is the chain of swept all-pass sections of the same dsp crate, of a number of stages and a `SweepRange` chosen when it is built, with a rate, a depth and a feedback control; its notches sit where the chain's phase passes an odd multiple of a half turn. All three report idle once the signal and the control inputs have been silent for the dsp's tail, or once it is exactly at rest where that comes first (a tail is finite at every feedback, and after a feedback is lowered it stays the longer one until the line is silent): the oscillator's phase runs with the frames, so a node moves it on by the frames that were skipped (the dsp's `advance`, from `Idle::start_block`) and honouring a report gives the same bits as dropping it.

`SweptDelay::synced` and `Phaser::synced` lock the oscillator to the song position of a published transport instead, a cycle of a length in beats (`division`, in `SyncedSweptDelayControls` and `SyncedPhaserControls`) on the transport's grid, with no rate cell and no rate input: the length of the cycle is the rate, so `SweptDelay::synced` takes a `SyncedSweep` (a `Sweep` without its rate). The spread between channels is kept. `Vibrato::synced` does the same with its swing (`SyncedVibratoControls`): the depth is the one that gives the swing at the rate the tempo makes of the length, and it has no rate input either.

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_delay::SweptDelay;
use tutti_units::Hz;

let (mut chorus, controls) = SweptDelay::<f32>::chorus(ChannelMap::STEREO);
controls.rate.store(Hz::new(0.8));

let (declaration, _processor) = prepare_alone(&mut chorus, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 5);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

A centre or a depth written to a cell moves at no more than an eighth of a frame of delay per frame, because a delay that moves bends the pitch it reads; the oscillator itself is the effect and is not limited.

A write to a cell wakes a skipped node of any of these types (`Processor::wakes`), which moves its ramps and oscillator on by the skipped frames on the values it had before it reads the cell, so from the write's block on it plays as a node called all along does.

The crate adapts algorithms to the node interface and holds no algorithm of its own.

The `serde` feature adds `Serialize` and `Deserialize` to the settings an app saves: `SyncedSweep`, and `Sweep` and the other settings of `tutti-dsp-time-varying-delay`.
