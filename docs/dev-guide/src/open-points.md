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
- **`Source::Constant(f64::INFINITY)` through `Real::from_design` becomes `f64::MAX`**, which is documented but easy to
  miss when a test feeds a non-finite block (`Float::from_f32` keeps an infinity).

## The contract

- **`impulse_arrives_at_latency` cannot hold for a linear-phase delay or a half frame.** The half-band oversampler is a
  symmetric filter whose response starts before its centre (the declared latency is the centre), and the first order of
  antialiasing is half a frame late, declared as one. The distortion nodes run the check where it holds (no oversampler, no
  order) and pin the others by the centre of the response of a nearly linear curve. A check that takes the centre of the
  response, or a latency that may be a half frame, would cover them.
- **`Control` wants `Quantity` and `Param` wants `ParamValue`.** The dsp's drive types (`ClipperDrive`, `TubeDrive`,
  `HysteresisDrive`) are range-checked wrappers of `Db` that are neither, so the cells are `Param<Db>` with the wrappers'
  `MIN` and `MAX` as the range, and the node builds the wrapper with `clamped` where it aims the runner.

## Transport

- **A delay cannot follow a tempo.** `Delay` and its `DelaySync::Synced` take a tempo, and a node has no transport to read
  at `output_frame` yet (where the snapshot type lives is undecided). `FeedbackDelay` offers the time in seconds
  only and leaves `DelaySync::Synced` and `NoteTimes` out until the transport exists.

## tutti-dsp

- **The delay's tail is to 60 dB only.** `Delay::tail` takes no floor (it is to `TAIL_FLOOR`, 60 dB down), where `Filter::tail`
  and `Dynamics::tail` take one. `FeedbackDelay` stretches it to `Idle::FLOOR` by the ratio of the two depths (twice), which is
  exact for the trips of a loop and never short; a `Delay::tail(floor)` would remove the factor.
- **A swept delay and a phaser cannot be told where their oscillator is.** `ModulatedDelay` and `Phaser` own their `Lfo`s and
  expose no `locate` or `skip(frames)`, so a node that was skipped while idle would have its oscillator behind the frames. The
  chorus, the flanger, the vibrato and the phaser therefore never report idle (and have no tail to report); a way to move the
  phase to the frame the node is called at would let them report once the tail is out.
- **`Delay::process` takes a per-frame time and feedback, and `ModulatedDelay` takes none.** `FeedbackDelay` aims both on the
  grid and lets the dsp's ramps carry them (the time at `DELAY_SLEW`), because a signal frame is not ramped and a time that
  jumped with the cell would click; the signal path of `DelaySignals` is therefore not used, and a flanger swept by a control
  input moves at the dsp's slew and not at audio rate.
- **`Sweep::vibrato` has no clamped form.** It refuses a swing or a rate of zero, so the vibrato's controls stop at 0.001 cents
  and 0.5 Hz instead of at zero, and the node keeps the previous sweep when the dsp refuses (which its ranges rule out).
- **`EnvelopeFilter` and `Multiband` have no clamped form.** Every other dynamics runner has `retarget_clamped` and a clamped
  curve; `EnvelopeFilter::retarget` and `Multiband::retarget` return a `Result`, and `CrossoverDesign::new` refuses splits that do
  not increase or reach Nyquist. The nodes keep every value in the range the dsp accepts (`Svf::cutoff_range`, `MIN_Q`,
  `MAX_Q`, the depth's `MAX_DEPTH`, the band controls clamped by `CompressorCurve::clamped` and `clamped_ballistics`), and keep
  the previous controls (the envelope filter) or the previous splits (the multiband) when the dsp still refuses; splits an app
  writes out of order therefore do nothing.
- **`Multiband::tail` is too dear for a block.** It runs the crossover's filter over the ring-out of every band (up to a second
  a band, as `Crossover::tail` says), so the node never reports idle. A tail from the poles of the sections (a closed form of
  their spectral radius) on `CrossoverDesign` would let it report.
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
- **The cut, bell, tilt, graphic, EQ band, DC blocker, crossover and analog-circuit designs have no clamped form.** Each
  returns a `Result` for a frequency outside `(0, Nyquist)` or a gain past `MAX_GAIN`, and the nodes move their controls
  into the range first (20 Hz up to 0.499 of the rate, the gain range of the design), so the refusal cannot happen from a
  control; the nodes still carry a `None` that keeps the design they have (or the identity at the start). A clamped
  constructor beside each (`CutDesign::design_clamped`, `Svf::peaking_clamped` and the shelves, `FirstOrder::dc_blocker_clamped`,
  `LadderCoefficients::new_clamped`) would remove the branch. The one refusal a control can reach is the matched bell's
  `BellError::Narrow` (a low centre with a high Q and a large gain, poles closer to the unit circle than `MIN_DECAY`): the bell
  keeps its design; a clamp that lowers the Q or the gain to what the design places accurately would play the value.
- **`Crossover::tail` runs the filter over the ring-out of every band** (up to a second a band), so it cannot be asked on the
  audio thread. The node asks the tail of each band's sections (`Sos::svf` and `Section::tail`), once for each design; a
  `CrossoverDesign::tail` of the same closed form would do it without the node building the sections.
- **`Sos::svf` and `Series` take their section count as a const.** A cut filter of a chosen family and order, whose order is a
  value of the app, runs as `Series<_, 16>` (the sections of a Linkwitz-Riley filter of order 32), and the graphic equalizer
  as `Series<_, 31>`; a smaller design pads the series with the identity, which costs nothing past the sections it has.
  A series whose capacity is a value of the node, without a const, would let one type serve every order.
- **A `Param<Drive>` has no range.** `Drive` is any float; the filter crate limits its drive controls to 0 up to
  `MAX_DRIVE` (16), which the dsp does not state.

- **`FadeLaw` has no form for a position.** `FadeLaw::gains` is the pair of gains at frame `k` of an `n`-frame fade, at the
  position `(k + 1) / (n + 1)`, so it never gives the two ends. The crossfade reads it as a fade of 1023 frames, at the
  position rounded to a multiple of 1/1024, and gives the ends itself (the first signal alone at 0, the second alone at 1).
  A `FadeLaw::gains_at(position)` over `Normalized` would drop the rounding and the two special cases.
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
- **A tremolo, an auto-pan, a ring modulator and a frequency shifter cannot be told where their oscillator is.** Each owns its
  `Lfo` or carrier and exposes no `locate` or `skip(frames)`, so a node that was skipped while idle would have its phase behind
  the frames. The four nodes therefore never report idle, though the first three have no tail and the shifter has one
  (`FrequencyShifter::tail`); a way to move the phase to the frame the node is called at would let them report once the input
  is silent for the tail. A dsp change that adds it is in progress separately.
- **The modulators take their controls once per call and no signal per frame.** `RingModulator::retarget` and
  `FrequencyShifter::retarget` take a frequency and a shift for the whole call, so a control input reaches the carrier on the
  grid and audio-rate frequency modulation of the carrier is not played; a `RingModulator` or a `FrequencyShifter` that takes a
  frequency or a shift per frame (as `Delay::process` does its time) would let the node read the input at every frame. The
  tremolo's and the auto-pan's rate and depth are in the same case, which suits a rate that sweeps slowly.

## tutti-nodes-idle

- **`Idle::rest` follows the tail it is given at each call, so a tail that grows after a report flips the node back.** The
  runner of the filter crate sets the tail only in the calls that do not follow a report, so a node that has reported stays
  idle through the silent calls after it; a node that sets it at every call (the compressor does) can be woken by a cell that
  lengthens the tail. Latching the report in `Idle` (`set_tail` ignored while `reported`) would give every node the rule.
