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
- **A rate written while an oscillator node is skipped plays the whole skip.** The first call after a skip moves the oscillator on
  by the frames skipped at the rate of the cell at that call (`Idle::skipped`, the dsp's `advance`), because the call cannot know
  when the cell was written; the skipped calls, called as dropped reports, would have swept the stretch before the write at the old
  rate. The idle tests of these nodes write the other cells during a skip, and a rate before it. A write that carried its frame
  (the graph's) would let the node advance in two steps.
- **`Source::Constant(f64::INFINITY)` through `Real::from_design` becomes `f64::MAX`**, which is documented but easy to
  miss when a test feeds a non-finite block (`Float::from_f32` keeps an infinity).

## The contract

- **`Control` wants `Quantity` and `Param` wants `ParamValue`.** The dsp's drive types (`ClipperDrive`, `TubeDrive`,
  `HysteresisDrive`) are range-checked wrappers of `Db` that are neither, so the cells are `Param<Db>` with the wrappers'
  `MIN` and `MAX` as the range, and the node builds the wrapper with `clamped` where it aims the runner.

## Transport

- **A delay cannot follow a tempo.** `Delay` and its `DelaySync::Synced` take a tempo, and a node has no transport to read
  at `output_frame` yet (where the snapshot type lives is undecided). `FeedbackDelay` offers the time in seconds
  only and leaves `DelaySync::Synced` and `NoteTimes` out until the transport exists.

## tutti-dsp

- **`Delay::process` takes a per-frame time and feedback, and `ModulatedDelay` takes none.** `FeedbackDelay` aims both on the
  grid and lets the dsp's ramps carry them (the time at `DELAY_SLEW`), because a signal frame is not ramped and a time that
  jumped with the cell would click; the signal path of `DelaySignals` is therefore not used, and a flanger swept by a control
  input moves at the dsp's slew and not at audio rate.
- **`Sweep::vibrato` has no clamped form.** It refuses a swing or a rate of zero, so the vibrato's controls stop at 0.001 cents
  and 0.5 Hz instead of at zero, and the node keeps the previous sweep when the dsp refuses (which its ranges rule out).
- **`EnvelopeFilter` has no clamped form.** Every other dynamics runner has `retarget_clamped` and a clamped curve;
  `EnvelopeFilter::retarget` returns a `Result`. The node keeps every value in the range the dsp accepts (`Svf::cutoff_range`,
  `MIN_Q`, `MAX_Q`, the depth's `MAX_DEPTH`) and keeps the previous controls when the dsp still refuses.
- **`Multiband::retarget`, `Crossover::retarget` and `Sos::svf` return a `Result` for what the node fixes.** The first two
  refuse a design of another band count than the one they were built with, and the nodes make every design from the splits they
  were built with, so it never happens; `Sos::svf::<F, N>` refuses a cascade of more than `N` sections, and each node picks `N`
  for the largest cascade of its design (16 for a cut filter, 31 for the graphic bank, 1 for a bell and a tilt). The multiband
  node drops the first result and the filter crate reads the second as the empty series when it is refused (`design::series`);
  an infallible `retarget` and an `svf` over a const that the design bounds would remove both.
- **`Dynamics::reset` and the runners' resets clear the gain to 0 dB.** A gain that rests elsewhere while the key is silent (an
  upward compressor or an upward band that lifts the level of silence, a leveller that cut the programme and a gate whose
  threshold is the level of silence) cannot be cleared to its rest, so those nodes never report idle (N35). A reset to the gain a
  silent key asks for, or a way to say it, would let them.
- **`Limiter` has no side-chain key and `Leveller`, `TransientShaper` and `EnvelopeFilter` measure their own input.** The nodes
  declare no key port for them because the runners take none; a key for the limiter would need `Limiter::process` to take one.
- **The dynamics runners' key filter is left off.** `KeyFilter` is a field of `DynamicsControls`, `GateControls` and
  the dynamic equalizer's band-pass, and the nodes leave it at `Off` (the band-pass of the dynamic equalizer is the runner's
  own): a node control for a high-pass on the key would be a control of an enum's variant and an `Hz`, which `Control`
  does not carry.
- **A per-sample cutoff has no ready runner.** `SvfCoefficients::tick` with a state of the caller's own is the documented
  path, but the `Filter` owns its states privately, so a node that wants per-sample control has to give up the filter's NaN
  reset and ramp, and rewrite them.
- **`Dynamics::process` takes its threshold as a slice per frame and nothing else per frame.** A node whose ratio or times
  are driven at audio rate has no signal for them, so it reads them on a grid. A `DynamicsSignals` field for each, with the
  same rule for a frame that is not finite, would let the compressor read them per frame too.
- **The makeup ramp has one length.** `Dynamics` ramps the makeup over the `steps` it was built with, so a node cannot
  change the ramp with the block or the control rate.
- **`Sos::svf` and `Series` take their section count as a const.** A cut filter of a chosen family and order, whose order is a
  value of the app, runs as `Series<_, 16>` (the sections of a Linkwitz-Riley filter of order 32), and the graphic equalizer
  as `Series<_, 31>`; a smaller design pads the series with the identity, which costs nothing past the sections it has.
  A series whose capacity is a value of the node, without a const, would let one type serve every order.
- **`TubeStage` does not rest at exactly 0.** The solve of the bias point leaves its output at about -1.29e-12 with a silent
  input, so a skipped call (+0.0) differs from a call on silence and the node never reports idle. A rest output of exactly
  zero (the residual subtracted, or the stage's rest solved to the float) would let it report once the coupling capacitor
  has rung out.
- **The nonlinear runners' tails are to `TAIL_FLOOR` only.** `DiodeClipper::tail`, `TubeStage::tail` and `Hysteresis::tail`
  take no floor (60 dB down, and `Unbounded` for the hysteresis), where `Filter::tail` and `Dynamics::tail` take one. The
  clipper and the tube node double the count to reach `Idle::FLOOR`, which is exact for the tube's single pole and errs long
  for the clipper's stiff mode. A `tail(floor)` on each would remove the factor.
- **`DiodeClipper::retarget` returns a `Result` for a cutoff it clamps itself.** The only refusal is a cutoff that is not
  finite, which the node's control has already kept in range; the node leaves the previous target (the call does nothing)
  where the dsp refuses. A clamped form (`retarget_clamped`, as `Dynamics` has) would leave no branch.
- **A `Waveshaper` drive has no range.** `Drive` takes any finite value, so the node keeps it from 0 to 1000 (60 dB) where it
  reads the control; the dsp's own limit, where a product past the float's range reads as its end, is not stated as a
  constant.
- **`Antialiasing::latency` rounds a half frame up.** The first order at the graph's rate declares 1 frame for 0.5 of a frame
  of delay, and at twice the rate 0 frames for a quarter. The node declares what the dsp says.
- **The second order of antialiasing loses two digits in `f32`.** It divides a difference of two values the size of the
  input by the difference of the inputs, so the `f32` output strays from the `f64` one by up to 1e-4 (1e-5 for the other
  shapes).
- **The oversampler keeps a NaN for the length of its filters.** `Oversampler::upsample` has no non-finite rule, so the node
  scans its input and resets the half-bands after a block that had one; an oversampler that reset itself would take the scan
  away.
- **The modulators take their controls once per call and no signal per frame.** `RingModulator::retarget` and
  `FrequencyShifter::retarget` take a frequency and a shift for the whole call, so a control input reaches the carrier on the
  grid and audio-rate frequency modulation of the carrier is not played; a `RingModulator` or a `FrequencyShifter` that takes a
  frequency or a shift per frame (as `Delay::process` does its time) would let the node read the input at every frame. The
  tremolo's and the auto-pan's rate and depth are in the same case, which suits a rate that sweeps slowly.
- **`Rotation::new` and `AmbisonicRotator::retarget` return a `Result` for what the node fixes.** `Rotation::new` refuses an angle that is
  NaN or infinite, which the clamped controls rule out, and `retarget` an order other than the rotator's, which the node builds
  every rotation with; `AmbisonicEncoder::retarget` refuses a NaN bearing likewise. The nodes keep the previous target when the dsp
  refuses. A clamped form would leave no branch.
- **`SpeakerLayout::gains` and `HrtfBinaural::retarget` refuse a direction no base contains.** The VBAP and HRTF nodes keep the
  previous gains or weights for it, and the stale target is part of the state: a stream that skips its silent blocks and one that
  does not give the same bits only when the control reads a direction a base contains at the call that resumes. A layout whose
  bases cover the sphere (or a gain function that is total, a nearest speaker outside the hull) would remove the branch.
- **`Distance` has no way to say whether its distance has arrived.** The node reports idle once the longest move the design allows
  (its glide, or the farthest delay at its slew) has had its frames since the last write that moved the distance, because
  `Distance::retarget` takes the longer of the glide and the frames the delay needs at the slew from where the ramp is, which the
  node cannot read. An `is_moving` (as `Ramp` has) would let it report after the move that was made.
- **`Distance::tail` takes no floor.** The delay and the read are exact frames and the air's ring-out is stated to 60 dB
  (`TAIL_FLOOR`); the node uses the exact count without air and takes it twice with it, which errs long for the delay it contains.
  A `tail(floor)` would remove the factor.
- **`HrtfSet` states no rate.** A `HrtfSet` is built for one rate and does not say which, so the HRTF node cannot
  check it against the graph's rate in `prepare`; the app builds the set at the rate it runs the graph at. A set that carries its
  rate, or a node that builds the set from the measurements in `prepare`, would let the node refuse a mismatch.
- **`ArcDegrees` is not a `ParamValue`.** The rotator's roll is a `Param<Azimuth>` (degrees, wrapped) because a cell of the
  roll's own unit does not exist; a `ParamValue` for `ArcDegrees` would let the cell say it is an arc.
- **`VbapGains` and the spread of `SpeakerLayout::mdap_gains` are not controls.** `SpreadAngle` is not a `ParamValue`, so the VBAP
  node has no spread control and pans a point source; a `Spread` (0 to 1) of the units crate converts to no `SpreadAngle`.
- **`Fold` has no per-channel gain control.** It is a matrix built once; a fold that follows a cell (a downmix level an app moves)
  would be a new node over `FoldLevels`, built again at a control's value.
