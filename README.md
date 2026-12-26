# tutti-nodes

Built-in audio and MIDI-driven nodes for the tutti graph, in small crates that each hold one family.

## Scope

This repository adapts the algorithms of [tutti-dsp](https://github.com/tutti-audio/tutti-dsp) to the node interface of [tutti-graph](https://github.com/tutti-audio/tutti-graph). A node here is a `Node<F>` for any graph float `F` (`f32` or `f64`): its `prepare` builds a dsp runner for a render configuration and returns the node's `Declaration` and its `Processor`. The crates also state the conventions every node follows, so that a family of nodes behaves alike: how a control reaches a node, when a node reports idle, and what a node does with a NaN.

A node driven by MIDI reads Universal MIDI Packets from an event input and turns them into what a node driven by signals,
or a plugin, takes. Which voice a note takes is `tutti-voice-allocation`'s, here; what a channel and a note were told
is the receivers', and what a packet says `tutti-ump`'s, of [tutti-midi-spec](https://github.com/tutti-audio/tutti-midi-spec).

It does not hold algorithms. An algorithm that is not in tutti-dsp goes to tutti-dsp first, and a node crate only adapts it: it owns the cells of the controls, reads the ports, calls the runner and reports latency and idle. Physical models of instruments are developed on the branch `instruments`. It does not hold the graph, which runs the nodes and knows nothing of what they compute, and it does not hold the session, which places nodes in a graph, names their controls and writes their cells. A node works on the graph alone.

In the stack, these crates depend on tutti-graph (the node interface), tutti-dsp (the algorithms), tutti-units (`Param`, `Hz`, `Q` and the other quantities) and tutti-buffers (`ChannelMap`, `Float` and the views of a block).

## Crates

Every crate is a directory of `crates/` named after it, and `testing/` holds what is never published. A name says what a
crate is:

- `tutti-nodes-<what>` is a node family, one crate each, or one of the three crates with no node that the families share
  (`tutti-nodes-control`, `tutti-nodes-cut`, `tutti-nodes-idle`). `tutti-nodes-stream` has no node either: it is the recorded audio the
  players share. `tutti-nodes-cv`, `tutti-nodes-midi`, `tutti-nodes-instrument`,
  `tutti-nodes-sfz` and `tutti-nodes-soundfont` are the families whose nodes read what a MIDI packet says.
- `tutti-midi-effects` and `tutti-voice-allocation` are pure crates, with no node and nothing of the graph: the
  algorithms of the MIDI effects and the voices of a note-driven instrument.

Levels are computed from the normal and build dependencies, optional ones included (a crate is one above the highest crate of this repository it depends on, and 0 if it depends on none). `cargo xtask check-layers` holds the table to the manifests, and CI runs it.

| Level | Crate | What it is |
|---|---|---|
| 0 | [`tutti-nodes-control`](crates/tutti-nodes-control) | `Control`: a cell, the control input that moves it on the node's `Declaration` and the range it stays in; `Control::modulation`, the input as a signal a dsp runner takes; `Grid`, the frames a control is read at, anchored to the output frame; `DesignedValues`, the values a design was last made for. std; depends on the node interface. |
| 0 | [`tutti-nodes-cut`](crates/tutti-nodes-cut) | `CutFade`: the frames a voice cut at once would still have given, falling to silence, fades that overlap summed. No node; `no_std`. |
| 0 | [`tutti-nodes-idle`](crates/tutti-nodes-idle) | `Idle` and `RingOut`: count silent input frames against a `Tail`, say when a node may report idle and clear its state in that call, keep the report through the calls it skips and say how many frames were skipped. `no_std`. |
| 1 | [`tutti-nodes-plugin`](crates/tutti-nodes-plugin) | `PluginNode`, a CLAP, VST 3 or Audio Unit plugin of `tutti-plugin` as a node, in the app's process or in a server the audio thread waits for up to a limit the app sets: its audio and event ports, its MIDI both ways, the transport it is told, a control input for any of its parameters, and its processor given back when the graph drops the node. std; empty on `wasm32`. |
| 1 | [`tutti-nodes-inlet`](crates/tutti-nodes-inlet) | `Inlet`, the frames a producer writes into a ring played bit for bit; `FollowingInlet`, the same for a producer whose clock drifts, read through a sinc resampler (`rubato`) that a PI loop on the ring's fill steers within 1000 ppm; `EventInlet`, events placed at their frames. Each returns a writer for the producer; the following inlet also returns its readings (ratio, fill, losses, lead). std. |
| 0 | [`tutti-nodes-stream`](crates/tutti-nodes-stream) | No node. `ClipSource`, recorded audio read by position, `MemorySource` over audio in memory, and `Conversion`, a source written once to a `ClipSink` at the sink's sample rate (`rubato`'s FFT resampler), run by the app, whole or in bounded steps. `Feeder` and `Pages` page a long source into the slots an audio thread reads, and `VoiceFeeder` and `VoicePages` the samples of an instrument's voices into a window each. std. The adapters over WAV, AIFF, FLAC, MP3 and Ogg Vorbis files are behind the features of those names. |
| 1 | [`tutti-nodes-clip`](crates/tutti-nodes-clip) | `Clip`, audio in memory placed on a published transport through a time map with a gain and fades, read by `tutti-dsp-sample` with every jump crossfaded by `tutti-dsp-splice`, and `ClipHandle`, which sets what it plays; `StreamedClip`, the same clip over the pages of a source, loaded off the audio thread by its `ClipFeeder`; and `Player`, a preview started by a trigger, off the transport, with `PlayerHandle`. std. |
| 1 | [`tutti-nodes-tap`](crates/tutti-nodes-tap) | `AudioTap`, which is also the recorder, and `EventTap`: nodes with no output that copy their input into a ring the app drains, stamped with the output frame, counting what a full ring refuses. std. |
| 1 | [`tutti-nodes-filter`](crates/tutti-nodes-filter) | `Svf`, `Ladder`, `DiodeLadder` and `SallenKey` (the state-variable filter and the analog circuits, with a cutoff and a resonance), `Cut` (Butterworth, Chebyshev, elliptic and Linkwitz-Riley low-pass and high-pass of a chosen order), `Bell`, `EqBand`, `Tilt` and `GraphicEq` (the equalizers), `Crossover` (a band for each output), `DcBlocker` and `Comb`. |
| 1 | [`tutti-nodes-oscillator`](crates/tutti-nodes-oscillator) | `Oscillator`, the band-limited sine, saw, square and triangle of `tutti-dsp-oscillator`, with a frequency and an amplitude control; with `min-blep-design`, the design of a minBLEP table. |
| 1 | [`tutti-nodes-gain`](crates/tutti-nodes-gain) | `Gain`, a gain in decibels; `Mix`, a weighted sum of inputs; `Crossfade`, a blend of two signals under a fade law; `Fade`, a level that takes a stated number of frames to move: each ramped by `tutti-dsp-interpolation`, with its levels as cells and control inputs; and `Vca`, a signal times a gain signal. |
| 1 | [`tutti-nodes-dynamics`](crates/tutti-nodes-dynamics) | `Compressor`, `Gate`, `Expander`, `UpwardCompressor`, `UpwardExpander`, `Limiter` (sample-peak or true-peak), `Brickwall`, `TransientShaper`, `Leveller`, `DynamicEq` and `EnvelopeFilter`, and `Multiband`, over `tutti-dsp-dynamics`, with their controls as cells and control inputs and, where the runner has a key, one of the signal itself or a side-chain. |
| 1 | [`tutti-nodes-resonator`](crates/tutti-nodes-resonator) | `ModalResonator` and `FormantFilter`, each driven by a signal, over `tutti-dsp-synthesis`. |
| 1 | [`tutti-nodes-synthesis`](crates/tutti-nodes-synthesis) | `Fm`, `Additive`, `Vosim`, `Fof` and `Grains`, sources with their controls as cells and control inputs, over `tutti-dsp-synthesis`. |
| 1 | [`tutti-nodes-delay`](crates/tutti-nodes-delay) | `FeedbackDelay`, the feedback delay of `tutti-dsp-delay-line`, with a time (in seconds, or a note value at a transport's tempo) and a feedback control; `SweptDelay`, a chorus or a flanger, `Vibrato` and `Phaser`, over `tutti-dsp-time-varying-delay`; the chorus, the flanger, the vibrato and the phaser free-running or locked to a transport's beat grid. |
| 1 | [`tutti-nodes-distortion`](crates/tutti-nodes-distortion) | `Waveshaper`, over the curves of `tutti-dsp-nonlinear`; `DiodeClipper`, `TubeStage` and `Hysteresis`, its circuits; each optionally run at 2, 4 or 8 times the rate between the half-band oversampler of `tutti-dsp-fir`; `BitCrusher`, over `tutti-dsp-quantization`. |
| 1 | [`tutti-nodes-modulator`](crates/tutti-nodes-modulator) | Modulation effects, which change a signal: `Tremolo` and `AutoPan`, a gain and a position swung by an LFO; `RingModulator`, a sine carrier times the signal; `FrequencyShifter`, every frequency moved by a shift in hertz: over `tutti-dsp-modulator`, with their rates, depths, carrier and shift as cells and control inputs; the tremolo and the auto-pan free-running or locked to a transport's beat grid. |
| 2 | [`tutti-nodes-modulation`](crates/tutti-nodes-modulation) | Modulation sources, which make control signals: `Lfo`, a wave of `tutti-dsp-oscillator`, free-running with a rate control or locked to a transport's beat grid, `EnvelopeFollower`, the peak level of a signal with an attack and a release over `tutti-dsp-dynamics`, `Envelope`, a delay, attack, hold, decay, sustain and release level from a gate and a trigger signal, each stage a cell and a control input, over `tutti-dsp-synthesis`, and `Automation`, a breakpoint curve over beats played against a transport. `AutomationRecorder` records one as breakpoints through an audio tap. |
| 1 | [`tutti-nodes-metronome`](crates/tutti-nodes-metronome) | `Metronome`, a click on each beat of a published transport's meter, accented on each bar's first, over `tutti-dsp-synthesis`: mono audio. |
| 1 | [`tutti-nodes-convolution`](crates/tutti-nodes-convolution) | `Convolver` (cabinets, filters and equalizers, a response for each channel or one for all) and `MatrixConvolver` (true stereo, N by M), over the partitioned FFT convolver of `tutti-dsp-fir`, each taking a new response while it renders, with a crossfade. |
| 2 | [`tutti-nodes-reverb`](crates/tutti-nodes-reverb) | `Freeverb`, `Fdn` (a feedback delay network), `Plate` and `Spring`, each with a pre-delay, a width (not the spring) and a wet level around the reverb of `tutti-dsp-reverb`; `EarlyReflections`, a tapped delay line, and `Decorrelator`, a velvet-noise filter on each channel; `ConvolutionReverb` behind `fft`, a pre-delay, a width and wet and dry levels around a convolution; `Shimmer` behind `fft`, a feedback delay network whose feedback is pitch-shifted. |
| 1 | [`tutti-nodes-spectral`](crates/tutti-nodes-spectral) | `PitchShifter` behind `fft`, over the phase vocoder of `tutti-dsp-stft`, with a shift in semitones and a mix as cells and control inputs; `Denoiser`, the harmonic/percussive separation `Hpss` and the vocoder `CrossSynthesizer` behind `fft`, over `tutti-dsp-spectral-mask`. |
| 1 | [`tutti-nodes-meter`](crates/tutti-nodes-meter) | `LevelMeter` (peak or RMS), `LoudnessMeter` (BS.1770 momentary, short-term, integrated, range and the true peak of each channel), `TruePeakMeter` (each channel and the largest) and `StereoMeter` (correlation, balance, mid and side from smoothed mean products), over `tutti-dsp-dynamics` and `tutti-dsp-analysis`: sinks that publish their readings, exactly and stamped with the output frame, in `tutti-rt-seqlock` cells. |
| 0 | [`tutti-nodes-feedback`](crates/tutti-nodes-feedback) | `feedback`, which makes a `FeedbackSend` and a `FeedbackReturn`: two nodes around one ring that put a signal back into the graph a fixed number of frames later, without a cycle, the same bits whichever runs first. |
| 1 | [`tutti-nodes-spatial`](crates/tutti-nodes-spatial) | `Panner`, `MidSide`, `Width` and `Polarity` (a mono source placed, a stereo pair converted and widened, channels inverted); `Distance` (delay, level and air by distance); `Vbap` and `AmbisonicEncoder`, `AmbisonicRotator` and `AmbisonicDecoder` (a source panned to a speaker layout, with a spread, and placed, turned, rolled and decoded in an AmbiX field); `Fold` (a channel map converted to another's); `Hrtf` behind `fft`: over `tutti-dsp-spatial`, each node declaring the map of every port. |
| 0 | [`tutti-voice-allocation`](crates/tutti-voice-allocation) | `VoiceAllocator` and `VoiceTable`: what each MIDI message does to an instrument's voices (start, steal, layer, release, cut, bend, retune), over the receivers of tutti-midi-spec. No node and no dependency on the graph; `no_std`. |
| 0 | [`tutti-midi-effects`](crates/tutti-midi-effects) | MIDI to MIDI: `Transpose`, `ChannelMap`, `MidiFilter` and `VelocityLaw`, and the `NoteLedger` under them, which keeps each Note Off with its Note On and each per-note message with its note; `Arpeggiator`, `NoteRepeat` and `MidiDelay`, free or on the beat of a `tutti-timeline` transport; `ClockOut`, such a transport as MIDI Beat Clock and its messages; `ClipPlayer`, a clip of events placed in beats. No node and no dependency on the graph; `no_std`. |
| 1 | [`tutti-nodes-cv`](crates/tutti-nodes-cv) | MIDI to control signals: `NoteToCv`, the notes of an event input as gate, trigger, pitch and velocity; `ControllersToCv`, its controllers, bend, pressure and per-note expression as signals. |
| 1 | [`tutti-nodes-instrument`](crates/tutti-nodes-instrument) | Instruments: `Instrument`, the notes of an event input on voices of an `InstrumentVoice` over `tutti-voice-allocation`, in stereo, with its sends and Master Volume and Balance; `ChannelStrip`, General MIDI 2's Volume, Expression, Pan and sends for a voice of one signal; `SynthVoice`, a sawtooth, low-pass and envelope voice, `SubtractiveVoice`, a voice of two oscillators with unison, a filter and two envelopes, and `MelodicPatch`. |
| 1 | [`tutti-nodes-sfz`](crates/tutti-nodes-sfz) | An SFZ instrument: `SfzNode`, the notes of an event input played by the regions of an SFZ file on voices of `tutti-sfz`, in stereo, and `LoadSfz`, which makes a parsed file and its samples ready, whole in memory or streamed from their files (`SfzFeeder`). |
| 2 | [`tutti-nodes-soundfont`](crates/tutti-nodes-soundfont) | A SoundFont instrument: `soundfont_instrument`, the `Instrument` over the regions of a `tutti-soundfont` bank, with `SoundFontPatch`, `SoundFontVoice` and `SoundFontHandle`, which gives a playing one another bank. |
| 1 | [`tutti-nodes-midi`](crates/tutti-nodes-midi) | MIDI to MIDI nodes: `Transpose`, `ChannelMap`, `MidiFilter` and `VelocityCurve` over `tutti-midi-effects`, each packet kept in its protocol, `Arpeggiator`, `NoteRepeat` and `MidiDelay`, free or synced to a published transport, `ClockOut`, the transport as MIDI Beat Clock, Start, Stop, Continue and Song Position Pointer, `ClipPlayer`, a clip played under it, and `ToMidi2` and `ToMidi1`, the Default Translations of M2-104 Appendix D. |

`testing/tutti-nodes-contract` is not published: the checks every node passes (every output sample written, no NaN latched, latency delivered as declared (or a symmetric response centred on it), idle honest and after the ring-out, a silent control input moves nothing, the same bits at every block length, `f32` and `f64` within a bound, no allocation in `process`), built on the node rig of `tutti-graph-node`; its `midi` module holds the packets a test of a MIDI node is written from.

`testing/tutti-nodes-bench` is not published either: `cargo bench -p tutti-nodes-bench` runs each node through the node rig at 512 and at 64 frames, beside the bare dsp call for the same block.

## How the crates are cut

tutti-nodes is a set of crates in levels. A crate depends only on crates at a lower level, never on one beside it or above it.

- **A level is computed from the dependencies:** a crate that depends on no other crate here is level 0, and any other is one above the highest it depends on, behind a feature or not. A dev-dependency does not count.
- **A level-0 crate is a concept that several families share,** or a family that requires no other crate here. `tutti-nodes-control` is the rule for a control and its input, `tutti-nodes-cut` the fade of a voice cut at once, `tutti-nodes-idle` the rule for an idle report and `tutti-nodes-stream` the sources of recorded audio and their conversion to the session's rate; each is one concept, and none holds a node.
- **A family crate holds the nodes over one area of tutti-dsp**, and no family depends on another family. `tutti-nodes-soundfont` is of the instrument family: a patch and a voice for `tutti-nodes-instrument`'s `Instrument`.
- **No crate is a bag.** There is no `core`, `common` or `util` crate, and no crate only re-exports the others.
- **A node crate holds adapters only.** The figure a design is built from (a coefficient, a tail) is the dsp crate's; the node clamps a control to the range it can play and nothing else.

## Controls

A control of a node is a `tutti_param::Param<U>` cell that the node owns and an app writes, and a mono audio control input that the node always adds to its declaration (`tutti_nodes_control::Control::declare`). The value on the input is an offset, added to the cell in the control's own unit (`tutti_dsp_interpolation::Offset`), and an unwired input reads silence, which is the offset 0. A modulation source reaches a control by a wire to its control input. The conventions are in the [reference](docs/reference/src/conventions/node-conventions.md) and the decision behind them is in the [contributor guide](docs/dev-guide/src/decisions.md).

## Dependencies

Every dependency is declared once, in the root `[workspace.dependencies]`. `tutti-units`, `tutti-buffers`, `tutti-graph-node` (and `tutti-graph`, a dev-dependency of the feedback tests), `tutti-rt-metrics`, the `tutti-dsp` crates, the `tutti-midi-spec` crates (`tutti-ump`, and the receivers of the voice allocation) and `flush-denormals` are git dependencies pinned by full revision until they are on crates.io, and crates.io refuses a crate with a git dependency, so these crates are published after them (release-plz publishes in dependency order). Every repository of the build takes the same revision of each upstream, the one tutti-graph and tutti-dsp build against, or the types of the node interface do not unify.

`tutti-nodes-cut`, `tutti-nodes-idle`, `tutti-voice-allocation` and `tutti-midi-effects` are `no_std` and build for `x86_64-unknown-none` and for `thumbv7em-none-eabihf`, a target with no 64-bit atomics. `tutti-nodes-control` and the node crates need `std`, because the node interface does (`PrepareError::Failed` boxes a `std::error::Error`). Every crate builds for `wasm32-unknown-unknown`. CI checks the three targets.

## Minimum Rust version

Rust 1.100, the toolchain `rust-toolchain.toml` pins. Raising it is a minor release.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
