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
  threshold is the level of silence) cannot be cleared to its rest, so those nodes never report idle (N27). A reset to the gain a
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
- **`FadeLaw` has no form for a position.** `FadeLaw::gains` is the pair of gains at frame `k` of an `n`-frame fade, at the
  position `(k + 1) / (n + 1)`, so it never gives the two ends. The crossfade reads it as a fade of 1023 frames, at the
  position rounded to a multiple of 1/1024, and gives the ends itself (the first signal alone at 0, the second alone at 1).
  A `FadeLaw::gains_at(position)` over `Normalized` would drop the rounding and the two special cases.
