# Decisions

The owner's decisions, with their dates. A decision is recorded here when it is made and is not edited afterwards; a
later decision that changes it is a new entry that names it.

## 2026-12-21: modulation reaches a node as a control input added to its cell (option A)

A control of a node is a cell the node owns and an app writes (`tutti_param::Param<U>`), and a mono audio control input that
the node always declares. The value on the input is an offset, added to the cell in the control's own unit; an unwired input
reads silence, which is the offset 0, and adds nothing. The units are `Linear` (`value + offset`), `Octaves`
(`value * 2^offset`) and `Decibels` (`value * 10^(offset / 20)`), in `tutti-nodes-control`.

The alternatives were B, events on one event input in the style of CLAP's parameter modulation (a MIDI 2.0 assignable
controller names the control and its 32-bit value is mapped to the control's range), and C, the session writing the cell
from the control thread. A was chosen because it needs nothing the graph does not already have, it is the only one that
modulates at audio rate (frequency modulation of a cutoff or a pitch), and several modulators into one input sum as audio
does. B is the strongest where plugins matter, since its offset-as-event model is CLAP's own, but it routes non-MIDI control
through MIDI controller numbers and gives up audio-rate modulation. C stays available for slow, UI-driven movement, since the
session writes the same cell.

A rejected variant of A makes the input replace the cell when wired. A node cannot tell a wire to silence from no wire,
because the graph gives no wired flag, so a value of 0 Hz would be read whenever the modulator outputs 0: the input must be an
offset, never an absolute value.

The rule for a node that retargets a runner is a grid: every 16 frames, at the input's value at the first frame of the
stretch; a node whose runner takes its control per frame reads it at every frame. (The grid's anchor is changed by the
2026-12-21 entry on the final upstream shapes.)

## 2026-12-21: the session is out of scope

(The part on a list of controls is replaced by the 2026-12-26 entry on listing the controls.)

The nodes work on the graph alone. There is no list of controls (`Controls`), no uniform address for a control and no session
API in this repository: a node's constructor returns the node and a typed handle of its cells (`SvfControls`,
`OscillatorControls`), and the session decides how to name and address them. The crates depend on the node interface and on
the dsp crates, never on the session, so the session can be built above them later without a change here.

## 2026-12-21: the node-authoring design on the final upstream shapes

Three prototypes of the node-authoring helpers were reviewed (D1, D2 and D3), and the owner approved the combination below.
Upstream, the owner had decided in tutti-graph's contributor guide that the port calls of a declaration return each index as
the port is added (O35, 2026-12-21) and that the declaration is a plain value, `Declaration::new()` with `&mut self` port
calls and no builder and no `build`, which the graph checks when it accepts the node (`Declaration::check`, O36,
2026-12-21). tutti-dsp took the matching change: every `Real` is `Lerp`, a design has a clamped constructor, and `Filter` and
`Dynamics` answer their own `tail(floor)`.

- **A control declares itself.** `Control::declare(&mut ports, cell, offset, range)` adds the control input to the graph's own
  `Declaration` and keeps the port it returns (from D2, on the plain value of O36), so a port is named once and there is no
  second pass to bind a table of ports. The processor reads `control.at(&inputs, frame)`.
- **The grid is anchored to the output frame (D2).** `Grid::cells(first, frames)` puts the points at the multiples of the
  step counted from frame 0, and the partial first stretch of a block keeps the previous target. It is the only design of
  the three whose output was proven bit-identical across block cuts, by a test that renders a modulated filter at several
  block lengths, which is kept and extended to the compressor and to every node by the contract.
- **Idle takes its clearing as an argument (D3).** `Idle::rest(quiet, frames, clear)` clears the node's state in the call that
  reports, and `take_resumed()` says when the next call is the first after a report, so a node cannot report and keep a state.
  The `run_range` helper of D3 stays, because `Block::new` and the runners still return a `Result`, and it gives them one
  silent fallback. The crate holds the count and the rule only; the node reports on its `Io` itself, so `tutti-nodes-idle`
  stays `no_std` and does not depend on the node interface.
- **A key is a kind chosen at construction (D1 and D2).** `Key::Own` or `Key::SideChain`, with the second port declared only
  for a side-chain. D3's fall back to self-keying on a silent key is not taken: a silent key is silence.
- **A steady path (new).** `DesignedValues` records the values a design was made for, so a node whose control inputs are silent and
  whose cells stay put makes no design at all, with no change of output.
- **Silence is read through the view.** `AudioInputs::is_silent` on the view `Io::audio` returns removes the flag read before
  the borrow and the second pass that tracked it.
- **The dsp has no error branch left in a node.** The node designs with `Svf::*_clamped`, `CompressorCurve::clamped`,
  `Ballistics::clamped` and `Dynamics::retarget_clamped`, with the ranges the dsp states (`Svf::cutoff_range`, `MIN_Q`,
  `MAX_Q`, `MAX_THRESHOLD`, `MAX_MAKEUP`), and the idle tail is the dsp type's own (`Filter::tail`, `SeriesFilter::tail`,
  `Dynamics::tail`).
- **The filter crate's cutoff floor is 20 Hz.** `MIN_CUTOFF` narrows the dsp's 1 Hz: a gain at the floor is measurable
  in a test of a few cycles, and every cutoff control of the crate shares the one constant (owner, 2026-12-21).
- **The filter nodes share a runner.** `Runner` holds the grid, the aim of the design, the idle report and the restart after
  a skip; a node gives it an `Aim` (its controls, their ranges and the design they make) and an `Engine` (the dsp processor:
  a `Filter` of a section, a `SeriesFilter` of a series, or the comb). A series owns its sections' memory, so the runner
  keeps one and the aim writes each new design over it. The analog-circuit nodes (`Ladder`, `DiodeLadder`, `SallenKey`) share one set of cells
  (`AnalogControls`) and the equalizer bands (`EqBand`, `Bell`) another (`EqControls`), because their controls are the same
  three values of the same units; the crossover, which has an output for each band, has its own processor.
- **A node of several kinds of one runner is one type; a node with another set of ports or another state is its own.** `Ladder`
  takes its tap and saturation when it is built, `Cut` its family, order and type (a `CutDesign`), `EqBand` its shape,
  `Comb` its form (a feedback comb has a damping control and input, a feedforward comb none) and `GraphicEq` its bank (ten or
  thirty-one bands, each with a gain control and input); the diode ladder and the Sallen-Key filter, whose dsp types and
  resonance scales differ, are not variants of the ladder.
- **Once a node has reported idle it stays idle through the silent calls that follow.** The runner sets the tail only in the
  calls that do not follow a report: a cell that lengthens the tail while the node is skipped would otherwise make the call
  that is not skipped ring where the skipped one does not. The first call after a report takes the runner to the design of the
  cells' values (what the skipped calls would have run on) and aims at the control inputs' first frame from there.
- **A crossover split above the top, or at or below the one before it, is moved by the node.** Each split reads at least 1
  percent above the one before it and under the top of the range, so the design the dsp takes is always valid.
- **A comb's damping is the Freeverb coefficient.** `s[n] = (1 - d) y[n] + d s[n - 1]` over `Normalized`, 0 passing
  everything, which is `OnePole::from_coefficient(1 - d)`; a cutoff in hertz would have no value for "none".
- **The contract drives the node rig only.** The contract's own driver over `PortViews` and `Io` is deleted: the rig marks
  an input silent (`silence_audio_input`), skips an idle node (`honour_idle`, `skipped`) and reads a marked-silent unwritten
  output as zeros.

Where the owner was silent, the plainest option was taken: the control range is typed in the control's own unit (a
`RangeInclusive<U>`); the compressor's threshold is always per frame (a threshold written to its cell is heard from the next
block's first frame, as in a silent and an unmarked input alike) and its lowest value is `Db::FLOOR`, so that a silent key is
never under the threshold and the tail stays the figure `Dynamics::tail` gives; the filter keeps separate input and output
ports and does not move to `Filter::process_in_place`.

## 2026-12-21: the dynamics family

The family took the plainest option where the owner was silent.

- **A gate and an expander are two types over one private core, as are the upward compressor and the upward expander's curve.**
  The expander has the ratio control and the gate none (the dsp's `ratio: None` is the full gate), so the expander's control
  input is declared only for the expander. The two upward nodes differ in the dsp curve and not in a control, so they share one
  cell struct (`UpwardControls`) and one private processor over the curve.
- **A construction-time setting is an enum or a value of the runner's own type.** The limiter takes a `Lookahead` and a
  `Detection` (sample peak or true peak: the true-peak detector oversamples four times and may add latency, which the node
  declares), the transient shaper a `TransientTimes`, the dynamic equalizer a `DynamicMode`, the envelope filter a
  `FilterResponse`, the multiband the splits it starts at (which fix the number of bands). The dsp types are re-exported
  because the public API exposes them.
- **The knee is hard.** The knee is 0 dB, so each node has the controls an app moves most, and the dynamic equalizer's
  band-pass on its key is the runner's own.
- **The thresholds and ceilings are read at every frame and the rest on the grid.** The gate's, the upward nodes', the limiter's
  (threshold and ceiling), the brickwall's ceiling and each multiband band's threshold take a per-frame signal of the runner;
  everything else is aimed every 16 frames.
- **The multiband has a bypass and a solo for each band.** They are settings (see the decision of 2026-12-21 on controls and
  readings): `Param<bool>` cells with no control input.
- **The leveller reports by its tail at 0 dB and by the runner's rest elsewhere, and the multiband by its tail.** See N35 and N36.
- **The contract's step names up to 35 control inputs,** the controls of a multiband compressor of six bands (five splits and
  five controls for each band).

## 2026-12-21: the polish pass over the first six families

The choices of the pass that moved the dsp pin to 0937dff and closed the points the families left open. It names the 2026-12-21
entry on the final upstream shapes where it changes a bullet of it.

- **The idle latch is `Idle`'s.** `set_tail` does nothing while the last call reported, so every node stays idle through the
  silent calls after a report whatever its cells do, and no node carries the rule (it replaces the filter runner's "set the tail
  only in the calls that do not follow a report" bullet of that entry).
- **The nodes with an oscillator report idle and move it on by the frames skipped.** `Idle::start_block(first, frames)` is the
  distance from the end of the call that reported to the first frame of the call (0 for a call that follows one that did not
  report), and the node passes it to the dsp's `advance` after it has taken the runner to its cells' values (the chorus, the
  flanger, the vibrato, the phaser, the tremolo, the auto-pan, the ring modulator and the frequency shifter; the first
  three and the shifter ring and report once their tail is out, the other three in the first silent call). A rate, a shift or
  a frequency written to its cell while the node is skipped is taken to apply to the whole skip, because the call that resumes
  cannot know when it was written; the other cells jump to their values, as for every node. The ring modulator writes exact
  zeros for a silent signal, because its product with a negative carrier is `-0.0` and a skipped call writes `+0.0`.
- **The crossfade reads the law at the position.** `FadeLaw::gains_at(position)` gives the gains with the ends exact, so the node
  has no rounding to a 1024th and no case for the two ends; a position between two 1024ths is read as it is.
- **The feedback delay asks `Delay::tail(Idle::FLOOR)`.** The swept delay, the vibrato, the phaser and the frequency shifter ask their
  dsp types the same.
- **The filter family designs with the dsp's clamped forms and keeps no earlier design.** The ladder, the diode ladder, the
  Sallen-Key filter, the cut filters, the bell, the tilt, the equalizer band, the graphic equalizer, the DC blocker and the crossover
  take `new_clamped`, `design_clamped`, `Svf::*_clamped`, `dc_blocker_clamped` and `CrossoverDesign::clamped`, so the `Aim` of the
  runner returns a design and the first design is the one of the cells' values. The multiband takes `CrossoverDesign::clamped` too,
  so splits an app writes out of order are moved above each other and not ignored.
- **The cutoff floor of 20 Hz stays; the drive floor and ceiling are the dsp's.** The 20 Hz floor narrows the dsp's 1 Hz on purpose
  (owner, 2026-12-21: a gain at the floor is measurable in a test of a few cycles, and every cutoff control of the crate shares
  one constant). The drive limits the crate invented, because the dsp stated none (16, then 1000), are dropped for the dsp's `MIN_DRIVE`
  to `MAX_DRIVE` (0 to a quarter of the largest `f32`): the saturators are a hard clip past a few, no product reason stands for a
  second limit, and the crate exports no constant of its own.
- **The crossover node keeps its spacing of 1 percent.** A split reads at least 1 percent above the one before it, wider than the
  dsp's 0.1 percent: a band narrower than that holds nothing a listener could pick out, and the figure is the one the node's test
  pins. The dsp's clamp then only moves what the node's spacing did not (a split under 1 Hz is not reachable, the controls start at
  20 Hz); the multiband has no spacing of its own and takes the dsp's.
- **The crossover and the multiband report idle by the dsp's analytic tail.** `CrossoverDesign`'s `Lti::tail` is read from the
  poles and costs a few operations a section, so the node asks it at every silent call with the idle rule's latch around it, and
  the `Crossover::tail` and the `Sos::svf` series of the node are gone. The crossover node takes a `tutti-dsp-lti` dependency for
  the `Lti` trait.
- **The contract checks a symmetric response by its centroid.** `impulse_is_centred_on_latency` takes the energy centroid of the
  impulse response and allows half a frame (a declared latency is whole frames, and the mean of two inputs is centred half a
  frame late); a causal response keeps `impulse_arrives_at_latency` (the first frame). A curve applied pointwise to a symmetric
  response keeps it symmetric, so the check runs on every waveshaper with an oversampler or an order of antialiasing and not only
  on a nearly linear curve; the circuits keep a state and are not symmetric, and keep the causal check.
- **A report is read against 1e-5 of the loudest output.** `idle_is_honest` reads the last frame of the call that reports, and the
  calls after it while the inputs are silent, against the idle floor (-120 dB) with 20 dB of margin: a tail follows the design the
  controls aim at, so a control that moves during the ring-out leaves it an estimate a few dB over the floor (the diode clipper at
  four times oversampling is 8 dB over it), and a report before the ring-out is tens of dB over.
- **A cell is written at a frame and not at a block.** `Instance::with_tweak_at(frame, ..)` splits the block the frame falls
  inside, so a test says when a cell is written and the write lands there at any block length; the idle tests of the oscillator
  nodes and the multiband use it. `with_tweak` by block index stays for the cells that move on every block.
- **The helpers of the test binaries are the contract's.** `script`, `played`, `assert_near`, `assert_same_after`, `amplitude`, `tone`,
  `channel`, `through_runner` and the rest of `measure` replace the copies in each crate's `support` module.

## 2026-12-21: the sources

The choices of the oscillator crate's second pass, which added the minBLEP oscillator, the wavetable oscillator, the noise node
and the chaos node beside the oscillator.

- **A source never reports idle, and the dsp's `advance` does not change that** (replaced 2026-12-23: a write now wakes a node). The existing oscillator's rule holds for all five
  (N45): the renderer skips an idle node until an input has sound, and a source's only inputs are control inputs a cell write does
  not touch. `advance` answers where the phase is after a skip; the open question of a source is who ends the skip.
- **The minBLEP oscillator is a type of its own and the wave is a setting.** Its runner takes a table and keeps a ring of pending
  corrections, so it is a different runner from `Oscillator`; the two share the processor (`PitchedProcessor`, over a `Tone`) and the
  `OscillatorControls`, and `MinBlepWave` (saw, square) is a construction-time choice as `OscillatorWave` is.
- **The noise colour and the chaos system are construction-time choices.** The colours differ in the stream only, and the four
  systems differ in the state they iterate, so one type each (`Noise`, `Chaos` over `ChaosSystem`) with the kind as a value (the style
  of `OscillatorWave`).
- **The coefficients of a chaos node are cells of the dsp's types.** `ChaosSystem` carries the dsp's maps and flows, and the node
  reads their coefficients back to start the cells, so it states no range and no type of its own. The cells are an enum with a
  variant for each system (`ChaosCoefficients`), since the systems have different coefficients.
- **The seed and the start are the node's, not a control.** A noise node starts its stream at its seed in every prepare, and a chaos
  node starts its orbit at the start of its system in every prepare. Neither stream is a function of a cell, so neither seed nor
  start is one.
- **The amplitude is shared.** `amplitude_control` and `scaled_by_amplitude` (the crate's `source` module) are the amplitude of the
  noise and the chaos nodes, which fill the plane from the runner and scale it; the oscillators read the amplitude with the frequency
  in one loop.

## 2026-12-21: the meter family

The family took the plainest option where the owner was silent.

- **A meter is a sink.** It declares its inputs and no output (N45). The graph runs a node with no outputs every block and
  gives one source to any number of sinks, so nothing is gained by passing the signal through, and a meter that did would pay a
  copy in every strip. The contract's checks of an output (every sample written, no latched NaN, the same bits at every cut, `f32` against `f64`, idle honesty) have nothing to compare on a sink, so the meter tests run them for the panics and the allocation they still catch, and pin the readings themselves (stamps, figures, the same bits of a reading at every cut, the two float widths) in their own tests; the contract is not changed.
- **A reading is a `Reading<Q>` in a `Readout<Q>`.** A level and the output frame it covers cannot be two gauges (a reader could
  pair them wrongly), so they are one value in a `tutti-rt-seqlock` cell (see the decision of 2026-12-21 on controls and readings).
  The quantity is a type parameter so that a readout of levels is not read as one of correlations.
- **The stamp is the frame at the end of the block.** `Io::output_frame()` plus the block's frames: the reading is current at
  that frame, and the measurement covers every frame before it. The stereo meter takes its readings over stretches of 16 frames
  and stamps the frame of its last complete stretch.
- **No meter reports idle** (N40). The stamp is the liveness a reader needs, and the integrated loudness and the true-peak hold
  are state that a skipped silence leaves stale.
- **The peak meter's reading is the highest level within the block.** A peak shorter than the block shows, which a level at
  the end of the block would let the fall hide. The RMS reading is the level at the end of the block.
- **Controls.** The peak and RMS meters and the stereo meter have one control, a time constant (`Linear`, seconds, 0 to 60 s),
  with a control input as every control has (N1). The true-peak and loudness meters have no value an app moves while they run, so
  they have no control input; their only control is the `Reset` request (N42), a `tutti_rt_request_flags` flag, not a cell: a
  cell written to a value and back between two blocks would not be seen.
- **The loudness meter refuses a map with no speakers** when it is built (`ChannelWeightError`), because the weights of BS.1770
  are per speaker. Its integrated loudness and range are written once per second (N41).
- **`tutti-dsp-analysis` is used for `stereo_reading` only.** The rest of the crate (spectral features, mel bands, onsets, tempo,
  the constant-Q transform) are offline analyses over a buffer with an allocation, an FFT or a long window, which `tutti-measure`
  and the spectral family own; a spectrum analyser is a node of the `fft` family, not a level meter.

## 2026-12-21: controls and readings (owner)

The owner approved four changes to how nodes publish and take values. Each is recorded as it lands.

- **Every loss count is `Losses` (owner).** The tap and the inlet count in a `Counter<Losses>`; the feedback pair counts in a
  `SharedCounter<Losses>` (`tutti-rt-metrics`' many-writer counter, because both halves add). A lost unit of the pair is a
  frame: a half that finds the other out of step adds `Losses::lost` of the frames of its own block, which is exact (the return
  plays that many frames of silence, the send skips that many frames of writing), and is the unit the tap and the inlet count.
- **A meter's reading is exact, in a seqlock cell (owner).** The meter family packed a level and its frame into one 8-byte
  `Gauge` word, which rounded a level to 0.01 dB, a correlation or a balance to 1/32000 and the frame to 48 bits. A reading is now
  the exact `(value, frame)` pair in a `tutti_rt_seqlock::SeqLockWriter` the audio thread writes (one writer by type, a write is a
  few relaxed stores, never a wait) and a `Readout` copies whole (never a mix of two writes: the sequence check discards a copy
  that a write overlapped, and the reader makes it again). `reading.rs`'s quantization is deleted with its tests. A seqlock has no
  `reopen`, so a node keeps its writers and lends them to each processor through `tutti_rt_slot`, as the tap does, and a node
  prepared again writes the same cells.
- **A choice or a switch is a `Setting` (owner).** `tutti_param::Param` takes a `Stepped` value (a `bool`, an enum with
  `#[derive(Stepped)]`) stored as its step, but `Control::declare` needs a continuous `Quantity` and a control input, and an
  offset to a choice means nothing. `tutti_nodes_control::Setting` is the cell without the port: the node reads `value` at the
  points of its grid and records `step` in the `DesignedValues` of its design, so a write is taken at the next grid point, and the first
  call after a skip reads it with the controls and jumps to it. It is used where the dsp can change the choice while running
  without a different state: the multiband's bypass and solo of each band, the freeze of the freeverb, the network and the
  plate (the spring has none), and the response of the state-variable filter (every response is the same section, so the
  coefficients ramp from one to the other with the state kept). The other kinds stay construction-time choices: a cut filter's
  order and family are a number of sections of a series of a fixed length, the crossover's and the graphic equalizer's layout
  are a count of bands, and the ladder, the Sallen-Key, the equalizer band's shape and the comb's form share the analog
  circuit path (`AnalogControls`) or a design of their own that this change leaves as it was, so they wait for a setting of
  their own.
- **A reverb that never rings out does not count silence.** A frozen reverb has the tail `Unbounded`; the count of silent
  frames stayed running under it, so a thaw found the count over the tail it then had and reported idle over the sound the
  reverb still rang. The shared reverb processor counts a block as silent only while the tail is finite.
- **A time becomes frames only through the units' converters (owner).** The loudness meter's frames in a second, the reverb
  stage's pre-delay reach used a bare float-to-integer cast; each now reads a `Seconds` and
  takes `to_samples` or `to_samples_ceil`. The stage keeps its reach and target in seconds, so the tail it adds is
  `Seconds::to_samples_ceil` of the reach. The step of a `Setting` (an index into the choices) is the one other cast of a float:
  it is a whole number below the count of steps, which `Stepped::from_step` reads exactly.

## 2026-12-21: the round that moved the dsp pin to 85437c5

- **A runner that rests away from its clear reports by its own word.** `Idle::rest_runner` reports when the tail has run (clearing the
  runner) or, before that, when the runner says it is at rest (`is_at_rest`), without clearing it: the upward compressor and
  expander, the gate that opens on silence or rests part open, the upward dynamic equalizer band and the leveller that cut a
  programme. Whether a runner rests at its clear is its own answer (`Dynamics::rest`, `Gate::rest`, `DynamicEq::rest`), which
  replaces the figure each node computed from its controls. A runner whose rest is the clear keeps the tail, because it comes before
  the flush-to-zero has taken a state that falls to 0 to the smallest floats.
- **A report clears once and the runner is moved on by the frames skipped.** `rest_runner` clears in the call that first reports and the
  silent calls after it report again and clear nothing, so a node called through the silence and a skipped one that `Idle::start_block`
  moves on (`advance`) are the same runner. The dynamic equalizer and the leveller move the design interval and the hop on, and the
  network, the plate and the spring move the phase of their modulation, their chunk count and their ramps on; the phase no longer
  starts again at 0 after each report.
- **The contract's check is exact and the node's own check is too.** The nodes that rest away from their clear are compared with a
  node that is never skipped (`skipping_equals_running`), which catches a clear to the wrong gain that the contract's two runs (both
  clear at the same call) cannot.
- **The waveshaper's 1000 was a safety limit, not a product range.** The crate had invented it where the dsp stated none, so the
  control takes the dsp's `MIN_DRIVE` to `MAX_DRIVE` and the crate's own constant is gone.
- **The vibrato's swing and rate reach 0.** A swing or a rate of zero is a plain delay at the centre (`Sweep::vibrato_clamped`). The
  dsp keeps the sweep inside the line, so under about 0.5 Hz a swing of 100 cents is less than it says.
- **Every direction has gains and weights.** The VBAP and HRTF nodes pan a direction no base contains to the nearest speaker or
  measurement, and a map of the wrong width is the one refusal of `Vbap::new` (a `SpeakerCount`, with no `VbapError`);
  `Hrtf::new` returns no error. A set built for another rate than the graph's is refused by `prepare`, where the set and the rate
  meet, as `PrepareError::Failed` over an `HrtfRateMismatch`.
- **The distance node is idle as soon as it has arrived.** `Distance::is_arrived` says whether the glide or the move at the slew
  that the last write asked for has had its frames, so the node no longer waits the longest move the design allows, and the steered
  nodes ask whether they have arrived and not how many frames an aim takes.
- **The multiband reports by its tail.** Its bands rest at 0 dB for every threshold the node takes, and `Multiband::is_at_rest`
  comes after the tail.

## 2026-12-21: the round that moved the dsp pin to a8ea88b

- **A runner at rest is at rest exactly.** A filter section's ring ends at 0 under flush-to-zero and every dynamics `is_at_rest` is
  exact, so the allowance of the node's own check (1e-19 in `f32`, 1e-150 in `f64`) is gone: `skipping_equals_running` compares to
  the bit and the dynamic equalizer band that lifts silence also passes the contract's `idle_is_honest`.
- **The cut leveller rests in `f32`.** Its skip tests run in both widths.
- **Every dsp tail takes the floor.** The swept delay, the vibrato, the phaser and the frequency shifter ask `tail(Idle::FLOOR)`, and
  `Idle::from_60_db`, which had no caller, is deleted.
- **A tail is a bound for an input of one sign from the input's peak.** The delay, modulated delay, spring, Freeverb, network and shadow
  canceller figures are longer than before, and the plate's and the shifter's are tighter; a node test that pins a figure recomputes
  it from the dsp's stated one.

## 2026-12-22: the round that moved the dsp pin to ab6028b

- **A node over a feedback runner goes idle by the runner's exact rest as well as its tail.** The delay, the swept delay, the vibrato,
  the phaser, the comb and the four reverbs ask `Idle::rest_runner` with the runner's `is_at_rest`: a quiet call reports when the tail has
  run, clearing the runner, or when the runner is at rest, clearing nothing, whichever comes first. `Idle` is not extended: `rest_runner`
  already lets a `Tail::Unknown` report by the runner alone, which is the one shape for the phaser, a flanger at a feedback of 0.95, a
  network whose modulation outruns its decay and a damped comb at a damping of 1.
- **The reverb processor is gated on `Tail::Unbounded` only.** A frozen reverb neither counts the silence it is given towards a tail it
  may have once it thaws, nor is at rest while it keeps sound; a reverb whose tail is `Unknown` counts and reports by its rest.
- **The stage's pre-delay is part of the rest.** The reverb is at rest when the runner and the pre-delay's line both are.
- **A rest can come before the tail in `f32`.** A runner reaches exact 0 at 1e-19 in `f32`, so the spring, the plate and the network at a
  short decay report at their rest before the proven tail to 120 dB; the tests assert that order from the dsp's own figures.
- **The tails got longer, so the silences of the tests that ran to them did too.** The Freeverb honest-idle test and the frozen-then-thawed
  test run at 8 kHz with silences recomputed from the dsp's tail (the thawed Freeverb's tail at 48 kHz is 341581 frames, over the silence
  the old test gave it, which left it unable to fail).
- **The contract has `frames_to_rest`.** A node test of a tail that is `Unknown` takes the frames to rest from the dsp's runner, run over an
  impulse and silence under flush-to-zero, and expects the node to skip the calls after it. Tests that run the silence to a rest that takes
  tens of seconds of audio run at 8 to 8.5 kHz, with one line in the network.
- **The filter runner's engine has an `is_at_rest`, `false` for a section.** Only the comb answers it; a filter section reports by its tail.
- **Freeverb advances.** The engine passes `advance(frames)` to the dsp, which moves the chunk count and the ramps.


## 2026-12-22: the round that moved the dsp pin to fc52a86

- **A section's tail bounds the sum of its response.** It is closed form, from the poles and residues, so a filter's figure is longer
  than before for a cascade (a third-octave bank at 12 dB rings for hundreds of thousands of frames at 48 kHz) and covers an input of one
  sign. No node computes a tail of its own. The graphic bank's honest-idle test renders at 8 kHz to stay short.
- **A filter states no tail while it ramps.** A node over a `Filter` does not report during a ramp, by `Tail::Unknown` and the rule
  `Idle` already has; `Idle` is not changed.
- **The crossover node asks its design's tail once a design.** `CrossoverDesign::tail` is not kept by the design and costs about a
  microsecond a section.
- **`Offset` and `Modulation` are the dsp's.** `tutti_nodes_control::Offset` is deleted, with its formula and guard tests, which
  `tutti-dsp-interpolation` has; `Control::declare` takes the dsp's type. `Control::modulation` borrows the control input's plane
  over a stretch with the control's law, so no node copies an input or applies an offset for a runner that does both.
- **The feedback delay's inputs are per frame.** The runner is aimed at the cells alone, on the grid, and takes the inputs as
  `DelaySignals`; the aim of both on the grid, which moved an input at the dsp's slew, is gone. The pre-delay of the reverbs takes
  signals of zeros.

## 2026-12-22: the round that moved the dsp pin to c1e36af

- **The silent count holds only frames that the current tail covers.** `RingOut` starts it again when a finite figure follows an
  unknown or unbounded one and when a figure is shorter, and keeps it when a figure grows. Keeping the count across a shorter
  figure was rejected: nothing proves that the state a longer design left is under the floor after the shorter design's ring-out.
  The call that first states the new figure is not counted, because the state may have moved within it. The price is that a cell
  written more often than the ring-out keeps a node from reporting until its runner is at rest (see the open points).
- **A node whose state moves with its signal states an unknown tail in a call with sound.** The envelope filter and the dynamic
  equalizer do, so that the count starts from the first figure after the sound and not from the silence in which the runner had
  none to give.
- **The four modulators take their control inputs per frame.** The grid aims the cells alone, so a written depth still ramps, and
  the dsp's `Modulation` signals carry the inputs.
- **The crossover node asks the dsp crossover for its tail.** The dsp keeps the figure of its target and states none while a
  split moves, so the node's own copy went, and with it its dependency on `tutti-dsp-lti`.

## 2026-12-22: the round that moved the dsp pin to f757417

- **The swept delay's and the vibrato's inputs are per frame.** The grid aims the cells alone, and the runners take the inputs as
  `ModulatedDelaySignals` and `VibratoSignals`. A node's range bounds its cells; what an input adds is bounded by the dsp's domain
  (the line, the stable feedback, under half a cycle a frame), as for the feedback delay.
- **The vibrato node owns the dsp's `Vibrato`.** Its own sweep of a swing and a rate went: the runner takes a swing in cents, so a
  per-frame rate keeps the stated swing, which a `ModulatedDelay` given a depth in seconds could not.
- **The state-variable filter node runs the dsp's `ModulatedSvf`.** The grid aims its cells and response, and its cutoff and
  resonance inputs are read every 8 frames. A node counts from frame 0 of the graph's outputs, so the filter runner `advance`s
  its engine over every frame it was not called for, which `Idle::start_block` answers.
- **The filter runner's engine takes the block's inputs.** `Engine::process` is given the call's audio inputs and the frames of
  the stretch, and the state-variable engine reads its two control inputs from them; a `Filter` and the comb ignore them. It is
  still the one method that filters. A signals type on the trait with a method of every `Aim` that answers nothing was rejected
  (nine aims would have answered it), and so was a second processor beside the shared runner.
- **An input of the filter is bounded by the dsp's domain.** The cell of the cutoff keeps the crate's floor of 20 Hz and the sum
  with an input may reach the dsp's 1 Hz, as every node whose runner takes the input does.

## 2026-12-22: a node's first call is a skip from frame 0

- **`Idle::start_block` counts the frames before the first call.** It answered 0 there, so a node added mid-stream started its
  oscillator at phase 0 on that frame, against the anchor on graph frame 0 its docs state. A second reading for the first-call gap
  was rejected: every node that moves state by `start_block` wants both, and the state-variable filter's runner had already grown a
  count of its own for it, which is gone. A first call past frame 0 is also answered `true` by `take_resumed`, so it takes the cells at
  once as a call after a report does; a node that counts frames calls `start_block` before `take_resumed`. Nodes that count none never
  call `start_block` and are unchanged.
- **The generators are not anchored.** An oscillator's phase counts the frames it has sounded and a noise or chaos stream starts
  at prepare. They never report idle and use no `Idle`, so they are exempt from the contract's `first_call_equals_silence_before`,
  and their tests pin that they fail it.

## 2026-12-22: the round that moved the dsp pin to 23fb9b7

- **The network and the plate are moved on by every frame they were skipped for.** `FdnReverb::advance` and
  `PlateReverb::advance` are constant time and give the bits of running the silence at any count, so the nodes pass the count
  as it is. A bound in the node was rejected: it worked around a loop in the dsp, and past it the phase of the modulation was
  not the graph's.
- **The dynamics control inputs are per frame.** The threshold, makeup and times of the compressor, the upward nodes and each
  multiband band, the gate's and the expander's but the ratio, the limiter's, the brickwall's, the leveller's and the transient
  shaper's are the runners' offsets. The grid aims the cells alone, so a written cell is heard from the next multiple of 16
  and an input is added once. What an input adds is bounded by the dsp's domain and not by the cell's range.
- **The ratios, the upward range and the splits stay on the grid.** Their runners take no signal for them.
- **The makeup cell ramps over the one length the runner is built with.** No node needs another, so none calls
  `retarget_clamped_in`.

## 2026-12-22: the round that moved the dsp pin to 54d79cf

- **The envelope filter, the dynamic equalizer, the crossover and the multiband take their control inputs in the runner.** The
  envelope filter's base, depth and quality, the dynamic equalizer's centre and quality and the splits are read at every 8th
  frame from the node's first; the attack and release of the envelope filter and the threshold, attack, release and range of
  the equalizer at every frame. The equalizer's ratio stays on the grid. The cells are aimed on the grid as before, and each
  runner is moved on by `advance` over every frame it was not called for, those before the first call among them.
- **The envelope filter is cleared once when it reports.** Its `advance` is for a filter reset and not retargeted since, so
  the node takes `Idle::rest_runner`, which clears in the call that first reports and leaves the silent calls after it to run on,
  where clearing each of them left a called filter and a skipped one at different places in the design interval.
- **A write made during a skip is checked on every node with cells.** The contract renders a node until it reports idle,
  writes a cell while its calls are skipped and compares what follows with the same node called through the silence, or with a
  stated figure where a skip does not run (a carrier's frequency). It fails when the node was not skipped at the write or
  when the write changes nothing, since a test that never skips proves nothing about a skip.

## 2026-12-22: the round that moved the dsp pin to acf50a0

- **A dsp `reset` keeps every count.** It clears signal state only; the design intervals, chunk counts, partition positions,
  hold counts, phases and dither streams stay, and the call that goes back to a start is `restart` (`reseed` for
  `GrainScheduler`). A node's idle clear is therefore `reset`, the frequency shifter's included, and no node calls `restart`:
  the oscillators and generators never report idle, and the modulators move their phase on by `advance`.
- **The circuits and the crusher count the frames they are not called for.** The diode clipper, the hysteresis stage and the
  tube stage call `advance` with the frames of `Idle::start_block` times the oversampling factor, which is exactly the number of
  frames the oversampler would have handed them, and the bit crusher calls it with the frames as they are. Each does it after
  a late first call too.
- **A circuit or a crusher first called past frame 0 aims at the cells.** A control input is read from the next multiple of
  16, as a node called all along reads it. Reading the input at the call's first frame aimed a node first called off the grid
  at a value one called from frame 0 had not read.

## 2026-12-22: the round that moved the dsp pin to 98070fc

- **The HRTF renderer is moved on by the frames it is not called for.** `HrtfBinaural::advance` is exact from any state and
  its cost does not grow with the frames, so `Steer` has an `advance` that only the HRTF renderer overrides, and `Steered` passes
  it `Idle::start_block` before it first aims. A skipped renderer of a response longer than the set's partition then sounds the bits
  of one that ran the silence.
- **A spatial node's first call past frame 0 is a skip.** `Steered` calls `Idle::start_block`, so a late first call takes the cells'
  values at once, as a call after a report does.
- **The first call after a skip reads no control input off the grid.** The spatial nodes take the cells' values there and read
  their inputs from the next multiple of 16, as the distortion circuits do. Reading the input at the call's first frame aimed a
  node first called off the grid at a value one called from frame 0 had not read.

## 2026-12-23: a write wakes a skipped node

- **The graph asks, the node compares (`Processor::wakes`).** A node about to be skipped is asked whether it wakes, so a write
  needs no handle back to the renderer. The alternative, a stamp on the graph that every writer bumps, was prototyped and
  rejected: it puts a graph type in the app's write path.
- **The cells are recorded where they are made.** `Control::declare` and `Ports::setting` are the only ways to a cell a
  processor reads, and both take a `Ports`, so `Ports::finish` covers every cell without a node listing them.
  `Setting::new` is gone.
- **Old values first, then the cells.** A woken call moves the state on by the skipped frames on the values the node had, and
  only then reads, which is what a node called all along did. The jump to the cells' values is kept for a first call past
  frame 0 alone.
- **A report stands through a woken call unless the node says `end_report`.** Most values are covered by the dsp's `advance`; a
  runner that must come to rest again, or whose ramp has no closed form, is asked again. A clear waits for a ramp it would cut
  short (`set_ramping`).
- **A late node's oscillator runs the frames before it on the cells it takes.** A node first called past frame 0 aims at its
  cells and then moves on over those frames: the values it was prepared with are not of them, and it plays as a node there from
  frame 0 with the same cells.
- **The sources report idle at an amplitude of 0.** This replaces the rule that a source never does.
- **Every processor is woken.** `Ports::finish` is the only way from a `Ports` to a processor.

## 2026-12-23: the reverbs are woken

- **The stage and the runner move on together, before a cell is read.** `Engine::advance` and the stage's own `advance` (the
  pre-delay's `Delay::advance`, the width and wet `Ramp`s, the pre-delay's reach) take the skipped frames, so no ramp is left
  for the reverb to stay awake for: neither `Idle::set_ramping` nor `Idle::end_report` is said.
- **A first call past frame 0 aims from the cells alone, then advances.** The runner and the stage take the cells' values at the
  top of the call and move on over the frames before it on them, so the phase of a modulation is that of a reverb there from
  frame 0. It reads its control inputs from the next point of the grid on, as a reverb called from frame 0 through silence does.
- **A reverb frozen while empty is not skipped again.** A frozen reverb never reports idle, so its waking check does not ask
  it to be.

## 2026-12-23: the spatial nodes are woken

- **A woken spatial node does not wait for its glide.** Every one of their dsps has an exact `advance`, so it reports once
  silent (the distance and the HRTF renderer once their tail has run) and the glide moves on over the skipped frames.

## 2026-12-23: the convolution nodes

- **A response is taps and a rate, and the node is made with one.** The capacity of the convolver (`Swap::longest`, or the
  first response's length) and the latency the graph is told are fixed by it, so a later one must fit.
- **The handshake is `arc_lend` and a `Gauge<Generation>`.** The handle publishes both responses of a fade as one
  value, and the one to come, so a block that lends it has all it may read. The gauge has the generation whose fade has ended.
  Since 2026-12-26 the newest response set wins (before, a second one was refused during a fade): the one to come waits for the
  fade's end, and either the processor takes it or the handle withdraws it for a newer one, by one atomic exchange, so the
  handle knows which responses can still be read. A queue of every response was rejected: the convolver fades between two,
  and only the newest is wanted.
- **A response that has rung out is replaced at once, with the state cleared.** A skipped node has cleared its convolver and
  a node called through the silence has not, and a fade run by one and not the other would tell them apart. Jumping once the
  response in force has had no sound for its tail gives both the same bits.
- **A channel of `Convolver` is a mono convolver.** The dsp's `Convolver` shares one response among its channels, and a response
  of a path for each channel is one convolver for each.
- **The convolution reverb has a dry level.** The other reverbs output the wet signal alone (N64); this one can blend the dry
  signal in itself, starting silent. Its dry signal is not delayed, so it takes no response with a latency.

## 2026-12-23: the contract drives event inputs

- **Events are stated by frame of the script, on the `Instance`.** A list for each block would be tied to one cut, and the
  checks build scripts of their own. `Shape` and `Step` are unchanged, so a case of an audio node is as it was.
- **An event is not a write.** `event_while_skipped_is_heard` adds the event itself, at several frames of the block, and also
  compares the node with and without it up to the event's frame: a node that applies an event at the start of its block does so
  skipped and called alike, so the comparison of those two alone would pass it.
- **A case that feeds no event is refused** by the checks whose verdict rests on the events, since they would compare nothing.

## 2026-12-23: the repository

tutti-midi-nodes is the MIDI-consuming counterpart of tutti-nodes. A node of tutti-nodes takes signals, and an adapter
here turns MIDI into them. MIDI-to-MIDI processors and instruments are planned as further families.

## 2026-12-23: NoteToCv

`NoteToCv` is `tutti-voicing`'s `VoiceAllocator` with one voice, mono or legato. It has no retrigger setting, since with one
voice the mode decides, and no glide setting: glide is what MIDI tells the channel. Its trigger is one frame at a `Start`,
and its pitch is in octaves from a reference note.

## 2026-12-23: the MIDI nodes live in this repository (owner)

The MIDI-driven nodes are in the same repository as the audio nodes, set apart by a directory: `crates/midi/` beside
`crates/audio/`. This changes the entry "the repository" above: tutti-midi-nodes is no repository of its own, and its
helpers are the `midi` module of `tutti-nodes-contract`. The package names are as they were.

## 2026-12-23: the voice allocation is a crate here (owner)

What `tutti-voicing` of tutti-midi kept after the note, channel, tuning and General MIDI rules moved to the receivers of
tutti-midi-spec (voice allocation, stealing, layers, a patch's own exclusive sets, the return to a key that is down and
the `VoiceCommand`s) is `tutti-voice-allocation`, under `crates/midi/`. It is named for what it does and takes no
`tutti-midi-nodes-` prefix, since it has no node. It depends on nothing of the graph. This changes what the entry
"NoteToCv" above names: `NoteToCv` is its `VoiceAllocator` with one voice. tutti-midi drops `tutti-voicing`.

## 2026-12-24: the MIDI effects are a crate without the graph (owner, D11)

The MIDI effect algorithms are `tutti-midi-effects`, under `crates/midi/`, which depends on nothing of the graph, and the
effect nodes are thin wrappers over it, as the audio nodes are over tutti-dsp. It is named as `tutti-voice-allocation`
is, with no `tutti-midi-nodes-` prefix, since it has no node.

- **The note ledger sends one Note Off for each Note On.** Two input notes on one output note are both sent, and their
  Note Offs go when the last one ends, because MIDI 1.0 asks a transmitter for a Note Off for every Note On.

## 2026-12-24: the MIDI effect nodes

- **An effect node's rate is its input's, plus what it keeps back.** One All Notes Off ends every note a node keeps, so one
  event in for one out refuses Note Offs the first time it ends a chord. The nodes that keep notes declare their
  capacity on top, and `ToMidi2` its 256 channels. Two streams can still ask for more (several All Notes Off with new notes
  between them inside one block, and per-note messages to a key struck again under another shift); what is refused is
  counted, and a Note Off among it is sent later.
- **The settings are read at the start of a call.** The grid of N15 is for a runner that is aimed, and an event effect has
  none. A shift is a `Param<Semitones>`; the routes, the pass and the velocity law are published through `arc_lend`, as each
  is one value that must not be read half written.
- **The velocity law has no ledger.** It moves no note, so it keeps nothing between events. It is `VelocityLaw` in
  `tutti-midi-effects`, and the node is `VelocityCurve`.
- **`ToMidi1` translates channel voice messages alone.** Every other packet is a Universal MIDI Packet that belongs to
  neither protocol, so it passes; `Message::to_midi1` gives bytes, which `tutti_ump::byte_stream::parse_exact` reads back
  as packets on their Group.

## 2026-12-24: key filters and side-chain keys

- **A key filter is a construction-time choice.** `with_key_filter(KeyFilterKind)` on the compressor, the gate, the expander and
  the two upward nodes returns the node and the filter's cells; a node without it has no filter and no extra ports. A de-esser is a
  compressor on its own signal with a band-pass.
- **No side-chain key for the limiter, the leveller, the transient shaper and the envelope filter** (owner). Each measures
  its own signal.
- **The multiband has no key filter.** `Multiband::tail` is proven for unfiltered band keys only.

## 2026-12-24: the instrument node

- **The instrument is the note logic with a render.** `Instrument<V, P>` is `VoiceTable` with voices of an
  `InstrumentVoice`, which adds to `NoteVoice` the rendering of a span and whether the note has ended. The block is split
  at each event, so a note starts at its frame.
- **The voice is mono and the instrument places it.** Level and pan are the channel's, by General MIDI 2 and RP-036, and
  are one gain for each side of each channel, so they cost nothing for each voice. A change ramps over 5 ms on a sounding
  channel.
- **The first voice is plain.** `SynthVoice` is one band-limited sawtooth, one low-pass and one ADSR envelope from the
  dsp crates, with velocity squared as its level (General MIDI 2 leaves the curve of velocity to the instrument). Its
  cells are read at note start, so it has no grid and no smoothing.
- **`MelodicPatch` plays nothing on a Rhythm Channel**, whose keys are percussion sounds the voice does not have.
- **The reading of system messages is the allocator crate's.** `InputReader` and `FrameClock` serve the CV nodes and the
  instrument.

## 2026-12-24: the shimmer node

- **The shimmer shares the network's controls and the reverbs' stage.** It is the dsp's `Shimmer` behind the same pre-delay,
  width and wet level as the other reverbs, and `Fdn` and `Shimmer` declare the network's controls through one type.
- **It reports idle at the dsp's exact rest, not after its tail.** A shimmer under a floor still rings, so only
  `is_at_rest` reports, and `advance` moves a skipped one on.

## 2026-12-24: the MIDI effects that play in time

- **The transport is `tutti-timeline`'s `Transport`** (D1), which `tutti-midi-effects` reads as a value and a node holds an
  `arc_lend::Reader` of. A synced node evaluates it at its output frame.
- **A synced step's place is its grid line.** Step `k` of a pattern is on line `k` counted from beat 0 (the nearest whole
  number of divisions where a meter change moves the lines off them), so a seek or a loop wrap needs no state to restart
  from, and a random pattern is a function of the seed and `k`.
- **Two steps are at least 64 frames apart** (`MIN_STEP`), which bounds the steps of a block and with them the declared
  rate. The bound is on the distance, not a count per block, so the cut does not change what is played.
- **The delay's echoes are in frames.** A tempo change after a note arrived, a seek or a loop wrap moves no echo already
  scheduled; a stop ends them. Echoes of one key that overlap end together, the ledger's rule.
- **The arpeggiator and the note repeat read the pedals and do not send them on**, since a pedal downstream would keep
  every note a step makes.

## 2026-12-24: the audio nodes that follow a transport

- **A synced node is made by its own constructor** (`FeedbackDelay::synced`, `Lfo::synced`) and has no control input for
  what the transport gives: a synced delay has no time input, a synced LFO no rate input.
- **A synced delay reads the tempo on the control grid and moves by the dsp's ramp**, so a tempo change sounds as a
  written time does.
- **A synced LFO's phase is the song position's at every frame**, located in `tutti_dsp_oscillator::Lfo`, on the lines of
  the transport's grid, so it keeps no state across a seek, a loop wrap or a skip.
- **The synced tremolo, auto-pan, swept delay and phaser are the synced LFO's scheme over the dsp's `locate`**, which keeps
  the free node's runner and its spread: the runner is located and runs one frame at a time. A vibrato has no synced
  form: its depth is a swing in cents at a rate in hertz.
- **The place on the grid is one function of `tutti-nodes-control`** (`transport_grid_position`: the frame's while
  playing, the beat's while stopped), and so is that place as cycles and their rate (`transport_grid_cycles`), since the
  families share them and none depends on another.

## 2026-12-24: the clock sender

- **The Song Position Pointer names the next sixteenth.** A pointer counts whole sixteenths, so from between two of them a
  Continue at once would leave a receiver behind by the fraction for as long as it plays. The Clocks wait for the sixteenth
  the pointer names.
- **A jump is a Stop and a locate on its frame.** A pointer is sent only while receivers are stopped (MIDI 1.0, Reception of
  Song Position and Song Select).
- **The first Clock is 1 ms after Start or Continue**, as the specification recommends, so on a position that one Clock is
  late.
- **No Clock while stopped.** MIDI 1.0 allows it and does not ask for it, and the node sleeps.
- **The Clocks are the 24ths of the song from beat 0**, not a grid of the transport, which counts from the meter change in
  force: a MIDI Beat Clock knows no meter.


## 2026-12-24: the clip player

- **A clip is a `tutti-midi-file` timeline**, of a Clip File or of a Standard MIDI File. It is published as a
  `ClipTimeline`, checked and in order, since a timeline's packets are a public `Vec`. `deny.toml` allows BSD-3-Clause for
  `encoding_rs`, which comes with `tutti-midi-file`; the crate has no features to turn off.
- **The chase is the General MIDI 2 receiver's**, fed the clip's events before the position. A loop wraps to one position
  each lap, so it reads nothing after the first; a seek back reads the clip from its start.
- **The chase tells a fresh receiver, and the one downstream is not**, so the player also follows which controllers it has
  left off their initial values and returns those the position does not set.
- **A stop returns every controller the clip moved**, as MIDI 1.0 asks of a sequencer, volume and pan among them; the next
  play chases them back.

## 2026-12-24: the metronome node

- **Audio out, with the click voice in the dsp** (owner, D5): `tutti-nodes-metronome` over `tutti_dsp_synthesis::Click`.
- **The beat is the meter's**, the lines of the transport's grid of the signature's beat length, so 7/8 clicks in eighths.
- **No count-in**: a stopped transport is silent.
- **A node added inside a click plays none of it**: the click starts with a beat.

## 2026-12-24: the automation node

- **`Automation` is a modulation source** (`tutti-nodes-modulation`) over the dsp's `BreakpointCurve`, the curve swapped
  whole through a `Publisher`, as the clip player's clip is.
- **It reads the transport at every frame** and lets the curve's hint find the segment: the curve checks the hint, so a
  seek or a loop wrap needs no `Jumps` count.
- **Its values are offsets** in the target control's kind, over the target's cell as the base.
- **Idle only stopped at 0.** A skipped node reads as zeros, and nothing wakes a playing node when the song reaches the
  next point.
- **Recording is the audio tap read on the control side.** `AutomationRecorder` turns the frames into points with the
  transport it is drained with, so the app drains before it publishes another. There are no record modes (touch, latch):
  how a take replaces a curve is the app's.

## 2026-12-24: a voice places itself

This changes "the voice is mono and the instrument places it" of the entry "the instrument node".

- **A voice writes stereo and its sends.** A SoundFont bank applies Volume, Expression and Pan by modulators it can
  replace, has its own send amounts and plays linked stereo samples, so the instrument can derive none of them. The
  instrument sums the planes and applies Master Volume and the level cell, the two that are the device's.
- **A voice reads one view of its channel**, `VoiceChannel`: the modulation, the whole `ControllerState` and the key's
  controls. A new fact is a new field, not a new argument.
- **General MIDI 2's channel laws are a `ChannelStrip`** that `SynthVoice` keeps, so another voice of one signal takes the
  same laws.
- **The Drum Set's preset Pan stays apart from the key controls.** It is the sound set's, so a voice with a pan of its
  own reads only what messages set.
- **A note that fades out reads its channel as it last sounded**, so what comes with the message that cuts it does not
  move it.

## 2026-12-24: the synth voice's Sound Controllers

- **`SynthVoice` responds to CC 71 to 78** (General MIDI 2 sections 3.3.11 to 3.3.18, RP-021). The specification leaves
  the figures to the instrument, so they are this voice's, one law for the resonance and the envelope times and a range
  in the parameter's own unit for the others.
- **A voice reads them from `Modulation::sound`**, as positions about the centre and no law, so a controller routed by
  Controller Destination Setting reads as the centre in the one place that knows the routing, and another voice gives
  them its own figures.
- **Vibrato Depth is an offset on the Modulation Depth**, not a factor: the voice has no vibrato of its own for a factor
  to act on. The offset is nothing at 64, so a full wheel still reaches the Modulation Depth Range (section 3.3.2).
- **Reset All Controllers leaves them** (RP-015); a General MIDI System On or a System Reset returns them.

## 2026-12-24: the plugin node

- **`PluginNode` is one node for both hostings.** A plugin in the app's process and one in a server differ in how a block
  is made and in nothing the graph sees, so the constructor is what differs: `PluginNode::in_server` takes the limit.
- **The node of a server waits, up to a limit the app sets** (N122). The alternative was to play each block one block
  late, which adds a block of latency to every plugin in a server and none in the app's process. R42 of the graph reference
  has the exception.
- **The node takes a plugin that is already activated**, and gives its processor back when the graph drops it. Loading,
  activating and deactivating are main-thread work with errors of their own, and stay `tutti-plugin`'s calls.
- **Only the parameters the app names get a control input** (`add_control`). A plugin may have thousands and a node at
  most 64 ports of a kind. The others are set through the plugin's controller, and the node carries them.
- **One control input for each, an offset** (N2), not one for automation and one for modulation. Where the format has
  modulation the offset is sent as one.
- **What the formats leave to the host stays with the app.** The node pauses nothing while a user holds a knob, and does
  not reset a plugin when the song jumps.

## 2026-12-25: one flat directory of crates (owner)

Every crate is a directory of `crates/` named after it, and every node crate is `tutti-nodes-<what>`. This changes the
entries "the MIDI nodes live in this repository", "the voice allocation is a crate here" and "the MIDI effects are a crate
without the graph" above: there is no `crates/midi/` or `crates/audio/`. The soundfont, instrument, event and control
signal crates are `tutti-nodes-soundfont`, `tutti-nodes-instrument` (it was the synth crate), `tutti-nodes-midi` and
`tutti-nodes-cv`. `tutti-midi-effects` and `tutti-voice-allocation` keep their names, as they hold no node.

## 2026-12-25: the envelope is a modulation source (owner)

`Envelope` is in `tutti-nodes-modulation`, beside the LFO, the follower, the automation and the recorder, and there is no
`tutti-nodes-envelope`. Its stage cells are read on the crate's one `GRID`.

## 2026-12-25: what tells a plugin the host records

A transport says where the song is and whether it plays, not whether anything records it. `PluginNode::with_recording`
takes a `Param<bool>` the app writes, one for all its plugin nodes, as the transport's `Publisher` is one for all of
them: one write reaches every plugin, and a plugin added in the middle of a take reads it at once. A switch on each node
would be as many writes, and one forgotten. The plugin is told the value while stopped too, since VST 3 and CLAP each
give playing and recording a flag of its own.


## 2026-12-25: a source is converted once, to the sink's rate

`tutti-nodes-stream` holds what the clip player reads: `ClipSource`, the memory source and `Conversion`. The design of the
player states that a source at another rate is converted before it plays, as an inert value the app runs. Where it was
silent, the plainest option was taken:

- **The sink states the rate.** A `ClipSink` has a `SignalSpec`, as a source does, so the conversion takes no rate of its
  own, and an `AudioBuf` is the sink in memory. Its channels are the source's, or the conversion is refused.
- **Progress and giving up are `step`.** A step reads at most a chunk; the app reads `written` against `length` between
  steps and drops the conversion to stop. `run` is the steps to the end. There is no callback and no flag.
- **A source that fails is converted up to the failure,** as though it ended there, so what the sink has does not depend on
  the chunk.
- **The FFT block is at least 4096 frames at the lower rate,** not the resampler's default of about 256: the conversion is
  offline, so the delay costs nothing, and the passband is flat to 0.99 of the lower Nyquist frequency.
- **A ratio that needs a block of more than 2^22 frames is refused,** as is a rate with a part of a hertz: the resampler
  takes whole rates, and its block grows with the ratio's terms.

## 2026-12-25: what a clip does where the design of the player is silent

`tutti-nodes-clip` has `Clip` and `ClipHandle`. Where the design was silent, the plainest option was taken:

- **The value is `ClipValue`,** since `Clip` is the node. With no map it plays at its own speed from the region's start.
- **A start and an end are the first frame at or after their beats,** counted from the engine's frames in each lap of a
  loop, so a clip at speed 1 reads its samples exactly on every lap and two clips that split a take leave no gap. A
  seconds map so moves by whole frames under a tempo edit.
- **A sinc is built to the next power of two** at or above the fastest speed of the clip when it is set, from 2 to 512,
  with a half-width of 8, so that a tempo change within that bound stays band-limited.
- **A side that starts at or before source time 0 enters at full.**
- **A clip does not read the transport's pending jump.** Its frames composed ahead are not yet emitted when the snapshot
  of the frame arrives, so a scheduled start or seek is composed again and lands on its frame.

## 2026-12-25: a clip's gain and fades where the design of the player is silent

- **A fade's curve is the level from silence.** A fade-in runs it forward from the clip's first frame, a fade-out backward to
  silence on its end, so a linear pair over the same frames sums to one.
- **A fade-out needs a length.** A clip without one ends where its layout does, which a map can put anywhere, so `set`
  refuses it.
- **A change of level starts no new side.** A `set` of the gain or a fade crossfades even on the sample's first frame,
  where a side that starts there would enter at full.

## 2026-12-25: what a memory clip reports to a locate

`ClipHandle::prepared` is the locate count of the transport the node rendered under last, once the value of the last `set`
is applied. The audio is in memory, so there is nothing to read ahead:

- **A memory clip reads nothing from a pending start or jump.** It composes from the snapshot that applies it, so a tempo
  map or a loop queued on the same frame is what it plays, and no preparation can be stale.
- **A transport of another rate prepares nothing,** so a locate over such a clip ends on its bound.
- **A clip has no `missing` count:** it is never unprepared once it has rendered.

## 2026-12-25: the chase of every Group (owner)

This changes "the chase" of the entry "the clip player".

- **Every Group the clip uses is chased**, each by the one General MIDI 2 receiver in turn, so the player and its node take
  no Group.
- **A clip keeps checkpoints of its status**, made with the `ClipTimeline`, so a jump reads from the one before the
  position and not from the start.
- **What the output was told is returned with the receiver's `chase_returns`**, over what every clip played has set, and
  then the status is sent. A controller can show its initial value and then its own on one frame.
- **Tuning programs no Channel has selected go last**, and the clip's events that may depend on them wait.

## 2026-12-25: the preview player

`Player` and `PlayerHandle` are in `tutti-nodes-clip`: they play the same audio by the same layout as a clip. Where the
design was silent, the plainest option was taken:

- **Its ports are a trigger, a release and the speed's control input,** in that order. A trigger or release frame at or
  above 0.5 is high, and only a rise acts, as for the envelope node.
- **Its speed is a `Param<PlaybackRate>` moved by the control input in octaves,** the cell read once a block.
- **A `set` stops what sounds.** The next trigger plays the new value.
- **The end of a region fades** by reading on through the file under silence. At the file's end there is nothing to
  read on.
- **A start on the sample's first frame, forwards, enters at full;** any other start fades in.
- **A removal fades what sounds** over the final block, at most 64 frames, as a clip does.
- **`PlayerHandle::is_playing` is whether a sound is playing at the end of the node's last block,** the design's "`Player`
  also publishes" that it has ended. It is false before a trigger, during the fade after an end, and once a `set` is
  applied; a retrigger leaves it true.

## 2026-12-25: the handing of a value to each processor is `tutti-nodes-control`'s

`Handoff` moved from `tutti-nodes-tap`, where only the taps used it, since the streamed clip's rings and pages need it
too. It is refused with the named `ProcessorAlive`, which a tap's `prepare` passes on as its cause.

## 2026-12-25: the sources over files

`tutti-nodes-stream` adapts the decoders of tutti-audio-formats, pinned at the revision `tutti-soundfont` pins, since the
workspace holds one revision of each dependency. Where the design was silent:

- **A source over a WAV or AIFF file takes its float as a parameter** (`WavSource<F, R>`), so that a float file of the
  other width is refused when it is opened. FLAC's source reads as either float, and MP3's and Vorbis's as `f32` only,
  so their types say it.
- **One refusal type, `OpenError<E>`:** the decoder's error, no stated length, or samples the source does not read.
- **A read gives the decoder's own error,** and a view of another width than the file's is refused by the decoder.

- **The converted copy on disk is a float WAV** (`WavSink`), written as RF64 past 4 GiB.

## 2026-12-25: the rings and the feeder of a paged source

- **The feeder knows no transport.** `Feeder::fill` is given spans of stored frames in order of need; what a clip wants
  loaded is for the clip to say.
- **Two `rtrb` rings of one place a slot.** A slot has one swap unanswered, so neither ring is ever full and no buffer is
  freed on the audio side.
- **No loom model.** The only shared state is the two rings, and `rtrb` is not built on loom's atomics, so a model
  would not see them. The order "drain, then read what the loader was told of" belongs to the node that does both.

## 2026-12-25: a clip over pages

- **One processor for memory and pages.** It is generic over where its frames are read from, so the two cannot drift.
- **A streamed clip has its own handle,** `StreamedClipHandle`, over a `ClipValue` with no audio: `set` checks the
  value against the source's length and the capacity's fastest speed.
- **The order "drain, then borrow" is one function,** modelled in loom over a ring with release and acquire where `rtrb`
  has them. The model uses loom's types by name, so it runs with the other tests.

## 2026-12-25: what a streamed clip loads

- **The feeder plans from what the node reads:** the transport and the value, and one gauge the node writes, its output
  frame. So a seek, a `set` or a loop needs no message of its own to the feeder.
- **The plan is the clip's own place function over the transport's runs,** cut where a clip opens or closes and where its
  map turns, each piece one interval of the source, and 64 frames past each cut for the old side of the splice there.
- **Stopped, the feeder plans as though the transport played** from the beat it is stopped on.
- **A plan is bounded** at 8 192 pieces, and `Filled::within` says how far it got.
- **A lookahead that is not finite and zero or longer is refused**; a long one keeps at most the source's pages.

## 2026-12-25: a streamed clip without its pages

- **A frame is there only with the 64 after it.** A gap is so seen while the old side can still be read, and it is a
  jump to silence for the splice, as an end is; an arrival is a jump from silence.
- **`missing` counts silent frames,** as they are emitted: those with a fade over them are heard and not counted.
- **A frame composed ahead without its pages is composed again** when they arrive, as for any change.
- **A queued start or seek is read ahead** from `Transport::pending_jump`, as the path that plays from it.
- **The feeder keeps its plan** while the transport, the value and the window stay. Under a transport loop of a few
  hundred frames a plan costs more than the read of a page.
- **`with_notify` is a publication the node reads,** so the feeder can be given a notifier after the node has gone to
  the graph.

## 2026-12-25: the changes queued on a transport

Latency compensation has nodes render frames ahead of the graph's output, each by its own distance, so a transport published
for the next block replaced the one in force too early for one node and too late for another.

- **A `Transport` carries the changes queued after it,** and a node takes the one in force on each frame, so all change on one
  frame. `SyncedTransport::read` is given the block, and `wakes` answers for a change queued in it.
- **An app gives a command with the first frame no node has rendered.** A later publication is followed late and counted as
  lost in `transport_losses`, which `other_rate` became.
- **The plugin node cuts its call at each change.** A plugin takes one transport a call.
- **A clip reads the queued changes too.** This replaces "a clip does not read the transport's pending jump", "a memory clip
  reads nothing from a pending start or jump" and "a queued start or seek is read ahead from `Transport::pending_jump`":
  every kind of change is read ahead now, by one path.
- **`prepared` of a stopped clip is about the roll it gets ready for:** the locate count of the first queued transport that
  plays, or of the last one queued where none does.
- **A stretched clip follows a queued tempo that moves its path by no more than its frames can,** a window forward and a hop
  back, and primes its other vocoder for a longer move.

## 2026-12-26: one value for what an app holds (owner)

- **A node returns itself and one other value.** What the app reads (counts, meters) is in that value's public field
  `readings`; what the app writes stays directly on it. A node with nothing to write returns its readings alone.
  `FollowingInlet` and `Denoiser` return three values on purpose: the writer of the one and the profile of the other go to
  another thread than the readings do.
- **A bare count of everything a node lost is `losses`,** a count of one kind of thing is `<things>_lost`, and a name that says
  which loss it is stays (`transport_losses`, `unplaced`, `unsent_replies`, `out_of_range`, `unmapped`).
- **Content is replaced by `set`, and the newest wins.** `set` answers a `Generation` and `applied` says when the node has
  taken it: a clip, a convolution response, a SoundFont bank and an SFZ file alike. Where voices keep what they sound,
  `collect` stays: it hands over a value that waits and gives back those let go.
- **A node whose one count is `transport_losses` shares `TransportReadings`** (`tutti-nodes-control`).

## 2026-12-26: the tuning an instrument is built with

- **It is part of the construction** (`Instrument::with_tuning`, `SfzConfig::tuning`), stored as program 0 of bank 0
  at every `prepare`: a dump alone would be lost at each new rate or device, and a render without it would play equal
  temperament without a word. For the same reason `SfzHandle::fork`, which carries the config, carries it, so a bounce
  plays it.
- **A System Reset returns to it,** as MIDI 1.0 returns a device to its power-up status. The allocator's reset keeps
  the programs and has every channel play equal temperament, so the table is stored again, which ends that.
- **A General MIDI System message gives equal temperament,** which is General MIDI 2's initial status; the table stays
  in program 0 for a channel that selects it.
- **A message that returns program 0 to equal temperament replaces the table,** a clip player's return at a jump among
  them: a receiver cannot tell it from a dump.
- **The SoundFont instrument takes the builder of `Instrument`** and needs none of its own.

## 2026-12-26: the subtractive voice

- **It stands beside `SynthVoice`,** which stays the small example of a voice, and shares its pitch, envelope, LFO,
  channel values and level.
- **A filter is a type,** sealed: the ladder and the state variable filter have other state and other controls
  (`Resonance` against `Q`), so the wrong cell cannot be written, and the kind is fixed for a voice.
- **One cutoff sum in cents,** so each source adds by its own figure and the range is applied once.
- **A grid of 16 frames from the note's start** carries the cutoff, pitch and LFO: what is rendered does not depend on
  block cuts.
- **Filters compute in `f64`,** being recursive.
- **Per-Note Volume takes the square law** of the channel's Volume. The specification gives no law for it.
- **The ladder's per-stage saturation is offered,** with one saturator at the input the default.
- **The unison is the voice's, built in** (`with_unison`), not a count of voices: its copies share the filter's sum, the
  envelopes and the note, and each side has a filter of its own. The count is fixed for a voice; detune, spread and blend
  are cells.
- **A wave fades into the next** on the same phases, since a jump of wave is a step in the output.

## 2026-12-26: a node's controls can be listed by name

The struct of cells that a node's constructor returns derives `tutti_param::Controls`. It lists the cells by the names of
their fields, for code that does not know the node: a session that carries values over when it builds a node again, a generic
editor, a saved project. The derive has to be here, because it is written on the structs of these crates. The names are those
of the fields, so renaming a field changes what a saved project calls it.

- A field that is not a cell is marked `#[controls(skip)]`: the readings, the reset of a meter, and data published to the node,
  such as the pattern of an arpeggiator. Without the mark the struct does not compile, so no control is forgotten.
- `PluginControls` does not derive it: the parameters of a plugin are listed by the plugin.
- `Control::declare` labels each control input with `control_label` of the cell it moves, the address of the cell. A session
  finds the input of a control by it, and no node says anything itself. The label is a number the graph never reads, so the
  graph does not hold the cells.
- Keys, saving and the session itself stay out of this repository.
