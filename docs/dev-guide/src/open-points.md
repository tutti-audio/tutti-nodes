# Open points

What the nodes still find missing or awkward in the node interface (`tutti-graph-node`) and in the dsp crates. None blocks
a node; each is a change to the crate named.

## tutti-graph-node

- **`Source::Constant(f64::INFINITY)` through `Real::from_design` becomes `f64::MAX`**, which is documented but easy to
  miss when a test feeds a non-finite block (`Float::from_f32` keeps an infinity).
- **A node is not told that it is bypassed**, so a node that keeps notes sounding goes on sounding them behind a bypass:
  the app ends them with an All Notes Off first.
- **A node that keeps no note releases none**: what `VelocityCurve`, `ToMidi1`, `ToMidi2` and `EventInlet` passed on ends
  only when their source says so, so a wire removed after one of them leaves its receiver with those notes sounding.
  `ClockOut` sends a Start and no Stop when it is removed.

## Instruments

- **`SynthVoice`'s release is not caught by the damper**, since the dsp envelope has no way back from release to sustain
  but a new attack.
- **Master Balance moves nothing.** No specification gives its curve.
- **A reply to a Universal System Exclusive message is dropped**, since the instrument has no event output.
- **An instrument plays the SoundFont bank it was made with.** Publishing another to a running one needs `Instrument` to
  lend a published value to its patch and voices, which `Patch` and `InstrumentVoice` are given nothing to receive by, and
  to end the notes of the old bank, whose regions the new one does not have.
- **The SoundFont voice does not read the Sound Controllers** (`Modulation::sound`, CC 71 to 78): they move its note
  only where a bank's modulator names them, and M86 gives `SynthVoice`'s figures alone.
- **A bank's Channel Pressure modulator still acts on a routed Channel Pressure.** Controller Destination Setting
  replaces what its source did, and `tutti-soundfont`'s default modulator takes the pressure to the vibrato whether it
  is routed or not: nothing the voice reads tells a routing of no effect from none.

- **`PianoNote`'s decay times and bridge do not follow its pitch.** Their cells start at a piano's figures for the pitch
  the node is built with; a pitch written later leaves them, since a cell cannot say that it was not written.

## Transport

- **A synced MIDI node's tempo reaches the delay only when a note arrives.** An echo already scheduled keeps its frame
  through a tempo change.
- **`Transport::next_grid_frame` and `jumps_between` are asked at the node's output frame**, which latency compensation
  puts ahead of the render block: a snapshot taken into force at a block's start is read for frames past it.
- **The transport of a synced node must count frames at the graph's rate**; a node does not check it.
- **A synced delay under a tempo map that changes along the song is never skipped while the transport plays**: the time
  moves with no publication, so nothing would wake it.
- **`ClipPlayer` chases one Group.** The General MIDI 2 receiver is a Group's; the other Groups of a clip get their
  programs, the lifted pedals and the returns, and no chase.
- **The chase carries no registered or assignable controller past RPN 0 to 5**, and what a System Exclusive message of
  the clip set after the new position is not returned.
- **A long chase is late.** A call reads `ClipPlayer::CHASE_STEPS` (1024) steps of a clip for a chase, so a seek past
  more events that are not a note's than that sends its chase, and the notes from the new position, some calls after the
  jump: 64 calls for a clip of 65 536 Control Changes, more for System Exclusive messages. Sending it on the jump's
  frame takes copies of the chase made with the clip and restored without allocating, which the General MIDI 2 receiver
  of `tutti-general-midi` cannot do: its `Clone` allocates, and it has no `clone_from` that keeps its room.
- **`ClockOut`'s grid is the meter's.** `next_grid_frame` counts its lines from the meter change in force, so under a
  signature with 64ths or finer, whose changes fall between two Clocks, the Clocks leave the 24ths of beat 0.

## tutti-dsp

- **The brass lips bend the pitch up and barely down.** `Brass` models the lips as one outward-striking valve, which sounds
  only above the bore's impedance peak, so lips set below the note flatten it by under 5 cents while players lip down about
  a tone and up about half a semitone (Boutin, Smith and Wolfe, JASA 147, 4133, 2020). The two-mode lips of Adachi and Sato
  (JASA 99, 1200, 1996), with their published figures, do not speak above about 500 Hz on this bore and play flat of the
  peak, so they do not replace it. The bore is one harmonic loop with no mouthpiece, which may be what the two-mode lips
  lack; a bore with a mouthpiece, or lips fitted to measured lip motion (Cullen, Gilbert and Campbell, Acustica 86, 704,
  2000), are the ways on.
- **`Multiband::retarget`, `Crossover::retarget`, `Sos::to_svf_into` and `SeriesFilter::retarget` return a `Result` for what
  the node fixes.** The first two
  refuse a design of another band count than the one they were built with, and the nodes make every design from the splits they
  were built with, so it never happens; the last two refuse a series of more sections than there is room for, and each filter
  node gives its series the room of the largest cascade of its design (16 for a cut filter, 31 for the graphic bank, 1 for a bell
  and a tilt). The multiband node drops the first result, and the filter crate asserts the last two in debug builds
  (`design::write_series`, `Runner`'s engine). Moving the band count into the type was judged worse than the `Result`.
- **`Antialiasing::latency` rounds a half frame up.** The first order at the graph's rate declares 1 frame for 0.5 of a frame
  of delay, and at twice the rate 0 frames for a quarter. The node declares what the dsp says.
- **The second order of antialiasing loses two digits in `f32`.** It divides a difference of two values the size of the
  input by the difference of the inputs, so the `f32` output strays from the `f64` one by up to 1e-4 (1e-5 for the other
  shapes).
- **A pre-delay, a width and a wet level are not in the dsp reverbs.** The reverb nodes compose them (N64) from `Delay` and
  a mid/side gain of their own, which is a few lines of arithmetic over two planes; a `Delay` of no feedback with a stated
  tail would let a node call it.
- **The reverb stage cannot take its width from `StereoWidening`.** `tutti-dsp-spatial`'s runner computes mid and side in the
  sample format, so at a width of 1 an `f32` output is within a rounding of its input and not equal to it, while N64 gives the
  reverb's own channels at 1 and the plate's tests compare them bit for bit. The stage computes them in `f64`, which is exact
  for `f32`. A `StereoWidening` that passes its input through once its width has arrived at 1 would let the stage call it.
- **`FdnReverb::new` takes a table of at most 16 line lengths in `FdnLayout::tuned`, and the layout is for a rate.** The
  node takes a count of lines and builds the layout in `prepare`, so a layout of its own lengths (`FdnLayout::new`) is not
  offered, and neither is a Hadamard matrix.
- **The plate's tail is loose for a short decay.** A short plate states about 1.8x its measured ring-out at -120 dB and 2.4x at -60 dB,
  the least a bound that multiplies the factors reaches; closer needs a signed response at design time.
- **A multiband with a band key filter is not proven.** `Multiband::tail` follows each band's compressor, and no bound is proven
  for one whose key is filtered; the node leaves the key filter off.
- **The figure of a key filter's ring assumes a key within full scale.** `Dynamics::tail` and `Gate::tail` count the ring of the
  key filter from a peak of 1, so a louder key can ring longer than the figure says.
- **A custom `GainCurve` is assumed monotone under `Db::FLOOR`.** The gain tails decide whether a curve still moves under the floor
  from its value there, which a curve that moves and comes back under the floor would defeat.
- **A cell that moves faster than the ring-out keeps a node from idling.** The silent count starts again for every shorter figure,
  so a cell written again and again in the silence leaves only the runner's exact rest to report by. A dsp figure that bounds the
  state left by the design before would let the count be kept.
- **The resonators ask for what they store on a slow clock.** `tail_now` reads every stored frame, so a node asks at most
  once a largest block (N127) and reports idle up to two of them after the sound is under the floor.
- **The graph has no per-block tail.** The split `tutti-graph` has no `Io::report_tail`, so a node can only report idle
  (`Io::report_idle`): the figure `tail_now` answers is used as yes or no, and nothing downstream learns how long a
  ring-out has left.
- **A string on a glide has no proven tail.** `KarplusStrong`, `WaveguideString` and `BowedString` answer `Tail::Unknown` until the
  glide has reached its target, because the loop changes in time and the lemma for a fixed loop does not cover it.
- **The damped comb has no tail where its Chernoff ladder fails.** `Comb::tail` and `CombFilter::tail_at_gain` answer
  `Tail::Unknown` there (a damping of 1, or a loop that fades too slowly for the bound), and the node reports only by the exact rest.
- **A moving read has no tail where the weight sum times the gain is 1 or more.** A modulated delay with a cubic read from a
  feedback of 0.8, and the higher Lagrange orders at their gains, answer `Tail::Unknown`.
- **The phaser has no tail.** The all-pass chain keeps its energy but a stage's absolute sum is up to `1 + 2 |c|`, so `Phaser::tail`
  is always `Tail::Unknown` and the node reports by `Phaser::is_at_rest` alone.
- **The reverbs have no tail where the lemma has no figure.** `FdnReverb`, `PlateReverb`, `SpringReverb` and `Freeverb` answer
  `Tail::Unknown` where the weighted-norm lemma gives no bound (a modulation that costs more per trip than the decay takes away).
- **The FDN has no tail during a line-length move.** A line whose length moves is a time-varying loop, outside the lemma.
- **`Delay` with a signal-driven time or feedback is covered in length and not in level.** The tail bounds the frames the echoes
  reach, and the level of an echo under a signal-driven gain is not proven.
- **A saturating analog filter's tail is proven for its linear regime.** The ladder, the diode ladder, the Sallen-Key filter and the
  saturated state-variable filter bound the linearised response, at a small amplitude; a loud signal through a saturating model is
  not covered, and a node over one reports by that figure.
- **A cascade's tail is loose.** The bound of a `Series` is a product of its sections' weights: 1.7 to 3.1 times the measured
  ring-out for a Butterworth cascade and 3.5 to 9 times for a 31-band graphic equalizer, so a node over one is called for longer than
  it needs.
- **A figure does not cover the state the design before it left.** `Svf`, `Filter`, `Crossover`, `Multiband`, `DynamicEq` and
  `EnvelopeFilter` answer `Tail::Unknown` while their coefficients move, and at arrival the figure of the new design, proven for
  that design's own response to its input. `Idle` starts its count again for a shorter figure, so the silence is counted against
  the new design, and keeps it for a longer one; neither is a bound on what the old design left in the state.
- **The dynamics runners have no tail under offsets.** After a call in which an offset moved a control they state
  `Tail::Unknown`, because the offsets set the knee and the times frame by frame and no figure of the controls bounds them.
  A node asks the tail after a call of offsets of zero, and then reads the controls' figure.
- **`DiodeClipper`'s stiff-mode term is measured.** The tail of the clipper's stiff mode is read against a measured ring-out and
  has no bound.
- **`NestedAllPass::tail` is rendered and measured.** The figure is read off a render of the structure and a measured bound, not
  proven.
- **The dynamics runners' follower-pole counts are not audited against an output peak.** The tail counts the poles of the followers
  and no test reads it against the peak of an output.
- **`CombFilter`, `Comb` and `AllPassFilter::tail` take no floor.** They state the tail to the dsp's own floor, so a node asks for
  the figure it has and cannot ask for another depth.
- **A Thiran all-pass of order 16 never reaches exact rest.** It can sustain rounding noise near 1e-17, so
  `ThiranAllPass::is_at_rest` can stay `false` for ever and a node over it reports by its tail alone.

- **`Follower` and `Detector` have no public tail.** The envelope follower node reads `ring` over the release pole, as the dsp's own
  private `pole_tail` does; a `Detector::tail(floor)` would replace those lines.

## The inlets

- **`rubato`'s `output_delay` is a frame over the delay it gives.** The sinc resampler reports 32 frames at ratio 1 with a
  64-tap sinc and delays its input by 31 (the first call takes a frame more input than it gives); the inlet states 31 as `OUTPUT_DELAY` (a reading in the lead, no declared latency) and
  counts the frame in the ring it needs. Its ratio is output over input, the inverse of the inlet's `ClockRatio`.
- **A drift of exactly 1000 ppm cannot be corrected inside a band of 1000 ppm.** The loop's ratio overshoots `1 + d` by up
  to 13.5% of `d`, so a producer more than 880 ppm off leaves the loop's model; one past 1000 ppm pins the ratio.
- **The following inlet's output depends on where the blocks are cut.** The ratio follows the fill once per block, so it is
  not given `output_does_not_depend_on_the_cut`; its own tests give the same bits at equal rates and positions within a
  frame for a drifting producer. A ratio read on a fixed grid of frames would not depend on the cut, but would read the
  sawtooth of a producer's pushes within a block as error.
- **The contract drives no in-place port.** A node with an in-place audio or event port is refused by every check.
- **The contract reads no latency of an event.** `impulse_arrives_at_latency` and `impulse_is_centred_on_latency` read
  audio alone, so a node that declares latency and gives events has its latency pinned by its own tests.
- **The renderer's debug check of an idle report reads audio alone.** `NodeMetrics::idle_breaches` counts a node that
  reported idle and then wrote sound into an audio output, not one that then gave an event (tutti-graph's to add). The
  contract reads the events itself (N86).
- **`MinBlepTable::design` is not a node's to call.** It allocates and transforms several hundred thousand points, so the minBLEP
  node takes the table in an `Arc` and the app designs it (tutti-dsp-oscillator's `design` feature, which makes that crate need
  `std`); the node crate takes the feature only as a dev-dependency. A table made once and shared by every voice is what the
  node asks for, but nothing in the dsp names a default pair of oversampling and crossings (the tests use 64 and 16, Brandt's).
- **The wavetable's step is made for every frame a control input moves.** `WavetableStep::new` takes a frequency and a position
  and chooses the levels and the waveforms with a `log2`, and the oscillator takes one step a sample, so a frequency or a
  position control input at audio rate costs a `log2` a frame; the dsp offers no cheaper update of a step for a new frequency
  at the same table.
- **No source but the oscillator has `advance`.** The minBLEP oscillator, the wavetable oscillator, the noise and the chaos
  runners cannot move on by a count of frames without playing them. It would not change the sources, which report idle only at
  an amplitude of 0, where nothing moves.
- **`Fold` has no per-channel gain control.** It is a matrix built once; a fold that follows a cell (a downmix level an app moves)
  would be a new node over `FoldLevels`, built again at a control's value.
