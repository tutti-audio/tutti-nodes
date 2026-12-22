# Open points

What the nodes still find missing or awkward in the node interface (`tutti-graph-node`) and in the dsp crates. None blocks
a node; each is a change to the crate named.

## tutti-graph-node

- **A cell write cannot wake a skipped node.** The renderer skips an idle node until an audio input has sound or an event
  input has an event. A node whose output depends on a cell (an oscillator at amplitude 0, whose app then raises the
  amplitude) would stay silent. The oscillator therefore never reports idle. A node that wants to be skipped needs a way
  to be woken by something that is not an input.
- **A cell written while a node is skipped takes effect without its ramp.** The first call after a skip jumps the runner to the
  cells' values (`Idle::resumed`), which is what the skipped calls would have done if they were longer than the ramp. A ramp
  longer than the stretch of silence before the sound (the compressor's makeup ramp of 5 ms, against a skip of one block) has
  not finished in a node that was called through the silence, so the two differ for a cell written shortly before the
  sound; a fade is the same case with its own length. The contract moves the compressor's makeup only in the checks that do not skip.
- **A hold written while the bit crusher is skipped counts the whole skip.** The position in the hold depends on the holds of
  the frames before, and the node moves it on by the frames skipped at the hold of the cell in the first call after the skip
  (`BitCrusher::advance`). The captured frames can then differ from those of a node called through the silence. A crusher that
  captured on the multiples of its hold, counted from frame 0, would not depend on when the cell was written.
- **A rate written while an oscillator node is skipped plays the whole skip.** The first call after a skip moves the oscillator on
  by the frames skipped at the rate of the cell at that call (`Idle::skipped`, the dsp's `advance`), because the call cannot know
  when the cell was written; the skipped calls, called as dropped reports, would have swept the stretch before the write at the old
  rate. The idle tests of these nodes write the other cells during a skip, and a rate before it. A write that carried its frame
  (the graph's) would let the node advance in two steps.
- **`Source::Constant(f64::INFINITY)` through `Real::from_design` becomes `f64::MAX`**, which is documented but easy to
  miss when a test feeds a non-finite block (`Float::from_f32` keeps an infinity).

## The contract

- **The checks are about an output.** A sink has none, so `writes_every_output_sample`, `non_finite_input_does_not_latch`,
  `output_does_not_depend_on_the_cut`, `f32_agrees_with_f64` and `idle_is_honest` compare nothing for a meter, and
  `impulse_arrives_at_latency` cannot be asked of it. A check that took a reading closure (read after each block, compared at the
  same frame across cuts, widths and honoured idle) would give a sink the same checks; the meter tests have their own rig
  (`Played`) for it.

- **`Control` wants `Quantity` and `Param` wants `ParamValue`.** The dsp's drive types (`ClipperDrive`, `TubeDrive`,
  `HysteresisDrive`) are range-checked wrappers of `Db` that are neither, so the cells are `Param<Db>` with the wrappers'
  `MIN` and `MAX` as the range, and the node builds the wrapper with `clamped` where it aims the runner.

## Transport

- **A delay cannot follow a tempo.** `Delay` and its `DelaySync::Synced` take a tempo, and a node has no transport to read
  at `output_frame` yet (where the snapshot type lives is undecided). `FeedbackDelay` offers the time in seconds
  only and leaves `DelaySync::Synced` and `NoteTimes` out until the transport exists.

## tutti-dsp

- **`Multiband::retarget`, `Crossover::retarget` and `Sos::svf` return a `Result` for what the node fixes.** The first two
  refuse a design of another band count than the one they were built with, and the nodes make every design from the splits they
  were built with, so it never happens; `Sos::svf::<F, N>` refuses a cascade of more than `N` sections, and each node picks `N`
  for the largest cascade of its design (16 for a cut filter, 31 for the graphic bank, 1 for a bell and a tilt). The multiband
  node drops the first result and the filter crate reads the second as the empty series when it is refused (`design::series`).
  Moving the band count into the type was judged worse than the `Result`, and `Sos::svf` waits on a series whose capacity is a
  value (the item on `Series` below).
- **`Limiter` has no side-chain key and `Leveller`, `TransientShaper` and `EnvelopeFilter` measure their own input.** The nodes
  declare no key port for them because the runners take none; a key for the limiter would need `Limiter::process` to take one.
- **The dynamics runners' key filter is left off.** `KeyFilter` is a field of `DynamicsControls`, `GateControls` and
  the dynamic equalizer's band-pass, and the nodes leave it at `Off` (the band-pass of the dynamic equalizer is the runner's
  own): a node control for a high-pass on the key would be a control of an enum's variant and an `Hz`, which `Control`
  does not carry.
- **`Sos::svf` and `Series` take their section count as a const.** A cut filter of a chosen family and order, whose order is a
  value of the app, runs as `Series<_, 16>` (the sections of a Linkwitz-Riley filter of order 32), and the graphic equalizer
  as `Series<_, 31>`; a smaller design pads the series with the identity, which costs nothing past the sections it has.
  A series whose capacity is a value of the node, without a const, would let one type serve every order.
- **`Antialiasing::latency` rounds a half frame up.** The first order at the graph's rate declares 1 frame for 0.5 of a frame
  of delay, and at twice the rate 0 frames for a quarter. The node declares what the dsp says.
- **The second order of antialiasing loses two digits in `f32`.** It divides a difference of two values the size of the
  input by the difference of the inputs, so the `f32` output strays from the `f64` one by up to 1e-4 (1e-5 for the other
  shapes).
- **The oversampler keeps a NaN for the length of its filters.** `Oversampler::upsample` has no non-finite rule, so the node
  scans its input and resets the half-bands after a block that had one; an oversampler that reset itself would take the scan
  away.
- **A pre-delay, a width and a wet level are not in the dsp reverbs.** The reverb nodes compose them (N64) from `Delay` and
  a mid/side gain of their own, which is a few lines of arithmetic over two planes; a `Width` runner and a `Delay` of no
  feedback with a stated tail would let a node call them.
- **`FdnReverb::new` takes a table of at most 16 line lengths in `FdnLayout::tuned`, and the layout is for a rate.** The
  node takes a count of lines and builds the layout in `prepare`, so a layout of its own lengths (`FdnLayout::new`) is not
  offered, and neither is a Hadamard matrix.
- **There is no shimmer.** `tutti-dsp-reverb` has no shimmer type: `FdnReverb::process_with` and `set_loop_delay` give a caller the
  feedback and the loop's delay, and a shimmer is the loop around them, a `PitchShifter` of `tutti-dsp-stft` (which needs
  `fft`) fed the feedback in chunks of 32 frames, its latency counted into the loop delay. That is an algorithm (the
  chunking, the gains that keep the loop under 1 and the clearing of the shifter), and a node crate holds none, so it
  belongs in the dsp first.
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
- **A string on a glide has no proven tail.** `KarplusStrong`, `WaveguideString` and `BowedString` answer `Tail::Unknown` until the
  glide has reached its target, because the loop changes in time and the lemma for a fixed loop does not cover it.
- **The bowed string has no proven tail until the bow lifts.** `BowedString::tail` is `Tail::Unknown` while the bow drives the
  string and states a figure only after it.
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

## The inlets

- **`rubato`'s `output_delay` is a frame over the delay it gives.** The sinc resampler reports 32 frames at ratio 1 with a
  64-tap sinc and delays its input by 31 (the first call takes a frame more input than it gives); the inlet states 31 as `OUTPUT_DELAY` (a reading in the lead, no declared latency) and
  counts the frame in the ring it needs. Its ratio is output over input, the inverse of the inlet's `ClockRatio`.
- **A drift of exactly 1000 ppm cannot be corrected inside a band of 1000 ppm.** The loop's ratio overshoots `1 + d` by up
  to 13.5% of `d`, so a producer more than 880 ppm off leaves the loop's model; one past 1000 ppm pins the ratio.
- **The following inlet's output depends on where the blocks are cut.** The ratio follows the fill once per block, so it is
  not given `output_does_not_depend_on_the_cut`.
- **The contract drives audio ports only.** The event inlet is tested through the node rig directly.
- **The chaos runners take their parameters once and expose no start that is always inside.** `Iterated` and `Integrated` keep the
  map or the flow they were built with and have no `retarget`, so a chaos node has no control but its amplitude, and the app
  chooses the system when it builds the node. Their `new` returns `None` for a start outside the bound, and the bound of
  `Lorenz` (a ball about `(0, 0, sigma + rho)` of a radius that is private) depends on the coefficients, so the node cannot name
  a start that is always inside: `ChaosSystem` carries the start, its constructors use the classical one, and `Chaos::new`
  returns `None` for a start the dsp refuses. A start accessor (`Lorenz::start`) or a `retarget` that keeps the state would let
  the node offer the coefficients as controls.
- **`Iterated::resets` and `Integrated::resets` have no reader.** An orbit that leaves the bound is put back at its start and
  counted in the runner, which the node owns on the audio thread, and a node has no way to publish a count an app can read
  (the same missing path as any node's loss count), so the count is dropped.
- **`MinBlepTable::design` is not a node's to call.** It allocates and transforms several hundred thousand points, so the minBLEP
  node takes the table in an `Arc` and the app designs it (tutti-dsp-oscillator's `design` feature, which makes that crate need
  `std`); the node crate takes the feature only as a dev-dependency. A table made once and shared by every voice is what the
  node asks for, but nothing in the dsp names a default pair of oversampling and crossings (the tests use 64 and 16, Brandt's).
- **The wavetable's step is made for every frame a control input moves.** `WavetableStep::new` takes a frequency and a position
  and chooses the levels and the waveforms with a `log2`, and the oscillator takes one step a sample, so a frequency or a
  position control input at audio rate costs a `log2` a frame; the dsp offers no cheaper update of a step for a new frequency
  at the same table.
- **No source but the oscillator has `advance`.** The minBLEP oscillator, the wavetable oscillator, the noise and the chaos
  runners cannot move on by a count of frames without playing them. It would not change the sources (they never report idle,
  because nothing wakes them), and the minBLEP oscillator's pending corrections would need to be dropped by it.
- **`LoudnessMeter::integrated` is a pass over every stored gating block.** The dsp's own doc calls it "a call for a display, not
  for each audio block" (0.4 ms for an hour, 9.6 ms for a day), so the node writes the integrated loudness and the range once per
  second of output frames. An integrated loudness kept as the histogram the loudness range already is (a fixed number of bins,
  the two gates read off it) would cost the same on every block and drop the `history` argument and `dropped_blocks`.
- **`TruePeakMeter` reads the largest peak of every channel together and since the reset only.** A peak for each channel, or a
  peak of the last block alone, would need the meter to expose its per-channel history; the node has the one reading per channel.
- **`stereo_reading` is a pure function of a stretch.** It keeps no state, so the node keeps a stretch of 16 frames of each channel
  to make the reading independent of the block, and smooths the four readings with a `Follower` over stretches. The smoothed
  correlation is the mean of the per-stretch correlations and not the correlation of the mean sums, which differ when the
  levels move; an accumulating form (sums of `l*r`, `l*l` and `r*r` through the follower, the ratio read after) would give the
  second and not need the stretch.
- **`clamped_ballistics` is in `tutti-dsp-dynamics`**, where its own doc says it lives until `tutti-units` has the clamped form;
  the level and stereo meters use it for their one time constant.

- **The convolvers have no `advance`.** `HrtfBinaural::reset` (and `Convolver::reset`) keeps the position in the partition and
  nothing moves it on by a count of frames, so a skipped HRTF renderer, or one first called after frame 0, cuts its partitions
  on other frames than one run through the silence. With a response longer than the set's partition the two differ by the
  rounding of the transforms (a unit in the last place at `f64`); within it, as in the node's tests, they are the same bits.
  An `advance(Samples)` on the convolver and the renderer would let the node move them on with `Idle::skipped`.
- **`HrtfSet` states no rate.** A `HrtfSet` is built for one rate and does not say which, so the HRTF node cannot
  check it against the graph's rate in `prepare`; the app builds the set at the rate it runs the graph at. A set that carries its
  rate, or a node that builds the set from the measurements in `prepare`, would let the node refuse a mismatch.
- **The rotator's roll is a `Param<Azimuth>`.** The roll is a wrapped azimuth in degrees; `ArcDegrees` is a
  `ParamValue`, so a `Param<ArcDegrees>` would let the cell say it is an arc.
- **`VbapGains` and the spread of `SpeakerLayout::mdap_gains` are not controls.** `SpreadAngle` is not a `ParamValue`, so the VBAP
  node has no spread control and pans a point source; a `Normalized` (0 to 1) converts to no `SpreadAngle`.
- **`Fold` has no per-channel gain control.** It is a matrix built once; a fold that follows a cell (a downmix level an app moves)
  would be a new node over `FoldLevels`, built again at a control's value.
