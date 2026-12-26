# tutti-nodes-reverb

Reverb nodes for the tutti graph: Freeverb, a feedback delay network, a plate, a spring, a shimmer, early reflections and a decorrelator, over `tutti-dsp-reverb`.

`Freeverb<F>`, `Fdn<F>`, `Plate<F>` and `Spring<F>` are the four reverbs of the dsp crate. Each takes a signal of any width (a `ChannelMap`) and adds the three things the dsp leaves to the caller: a pre-delay (`tutti-dsp-delay-line`'s `Delay`, in front of the reverb), a width (the difference of the two output channels against their sum, behind it; not on the spring, whose channels are springs of their own) and a wet level in decibels. Each control is a cell the app writes through the node's controls struct and a mono control input the node always declares; the value on the input is added to the cell (seconds for a time, linear for a mix, octaves for a frequency, decibels for the level, as `tutti-nodes-control` defines), and an unwired input adds nothing.

The output of each is the wet signal alone: the blend with the dry input is the graph's mix. The ports are, in this order, the signal input, the control inputs in the order the node's documentation gives, and the output (stereo for Freeverb, the network and the plate, the signal's own map for the spring).

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_reverb::Freeverb;
use tutti_units::{Mix, Seconds};

let (mut reverb, controls) = Freeverb::<f32>::new(ChannelMap::STEREO);
// An app moves the room and the pre-delay through the cells, from any thread.
controls.room.store(Mix::new(0.8).unwrap());
controls.pre_delay.store(Seconds::new(0.02));

let (declaration, _processor) = prepare_alone(&mut reverb, &RenderConfig::default())?;
assert_eq!(declaration.audio_inputs().len(), 6);
assert_eq!(declaration.audio_outputs().len(), 1);
# Ok::<(), tutti_graph_node::PrepareError>(())
```

The reverbs report idle once the signal and every control input have been silent for the dsp's tail, which the dsp states to the idle floor, plus the longest the pre-delay can be at present. The modulated feedback delay network, the plate and the spring keep the phase of their modulation and the count of their chunks of 32 frames since they were last cleared; each is cleared in the call that reports and, in the first call after a skip, moved on by the frames skipped (`advance`) before a cell is read, with the ramps of the pre-delay, the width and the wet level, so honouring a report gives the same bits as dropping it and the phase is the one the silence leaves. A write to a cell wakes a skipped reverb, which plays as one called all along.

`EarlyReflections<F>` is the dsp's tapped delay line as a node: a list of `Tap`s (a delay in frames, a gain and an output channel each) fixed when it is built, and no control. `Decorrelator<F>` is the dsp's velvet-noise decorrelator: each channel of the signal through a sparse filter of its own, of a density, a length and a seed chosen when it is built, with no control. Both report idle after the exact ring-out of their longest tap, and clear their line after a block that had a NaN or an infinity.

With the `fft` feature, `Shimmer<F>` is the dsp's shimmer as a node: the network with part of its feedback moved by an interval fixed when it is built, with the same pre-delay, width and wet level. It reports idle once the dsp says the whole loop is at exact rest, and moves it on over the skipped frames.

With the `fft` feature, `ConvolutionReverb<F>` is a room's impulse response as a node: the same pre-delay, width and wet level around `tutti-nodes-convolution`, with a dry level (silent by default), over a response for each channel or a matrix (true stereo, or mono into a stereo room). It takes a new response while it renders, through the `ResponseHandle` it is made with.

The crate adapts algorithms to the node interface and holds no algorithm of its own.

The `serde` feature turns on `Serialize` and `Deserialize` of the settings of the crates below that this one takes: those of `tutti-dsp-reverb` and, with `fft`, of
`tutti-dsp-stft`.
