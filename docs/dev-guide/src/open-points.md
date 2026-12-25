# Open points

What the nodes still find missing or awkward in the node interface (`tutti-graph-node`) and in the dsp crates. None blocks
a node; each is a change to the crate named.

## tutti-units

- **`Source::Constant(f64::INFINITY)` through `Real::from_design` becomes `f64::MAX`**, which is documented but easy to
  miss when a test feeds a non-finite block (`Float::from_f32` keeps an infinity).

## tutti-graph-node

- **A node is not told that it is bypassed.** This is a limit by design: the app builds a bypass from gain and mix nodes,
  and sends All Notes Off before it bypasses a node that keeps notes, which would otherwise go on sounding them.

## Transport

- **A jump that waits for a beat or a bar has no frame** until the transport reaches one, so it is in no snapshot and no
  node, a streamed clip's feeder included, gets ready for it before.
- **A synced delay under a tempo map that changes along the song is never skipped while the transport plays**: the time
  moves with no publication, so nothing would wake it.
- **A `ClipPlayer`'s chase is what a General MIDI 2 receiver keeps.** A controller, registered or assignable parameter
  or message an instrument keeps and that receiver does not is not chased.
- **A long chase is late.** A call of a `ClipPlayer` reads `ClipPlayer::CHASE_STEPS` (4 096) steps for a chase and
  writes about as many packets, so a status of more than some 2 000 messages, as a clip that stores many tuning
  programs has, sends its chase and the notes from the new position some calls after the jump, and the tuning programs
  nothing has selected some calls after those. The settings of a chase that are no tuning program are one piece of
  `chase_pieces` and are written in one call: 1 846 packets and some 80 µs with every controller of 16 Channels set,
  and some 10 200 packets and 0.4 ms with every setting a receiver keeps.
- **`MtcOut` does not send the time code of a followed source on.** A transport that follows an external source has the
  song's tempo map at another speed, so the seconds of its positions are not the song's seconds, by a factor and not only
  by the follower's trim, and the time code of a position is made of those seconds. An app that follows time code and has
  to pass it on passes on what it receives.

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
- **A pre-delay and a wet level are not in the dsp reverbs.** The reverb nodes compose them from a `Delay`, the dsp's
  `StereoWidening` for the width, and a gain of their own. The stage counts the pre-delay's part of the tail itself, from the
  longest the pre-delay can be; `Delay::tail` states a ring-out of its own, and using it there has not been tried.
- **`FdnLayout::tuned` has a table of 16 line lengths, and a layout is for a rate.** The
  node takes a count of lines and builds the layout in `prepare`, so a layout of its own lengths (`FdnLayout::new`) is not
  offered, and neither is a Hadamard matrix.
- **The plate's tail is loose for a short decay.** At a decay of 50 ms the figure is up to 1.84 times the measured ring-out at
  -120 dB and 2.45 times at -60 dB, about the least a bound that multiplies the factors reaches; closer needs a signed
  response at design time.
- **The multiband node offers no key filter on a band.** `Multiband::tail` counts the ring of a band's key filter, so the
  dsp would no longer keep the node from taking one.
- **The figure of a key filter's ring assumes a key within full scale.** `Dynamics::tail` and `Gate::tail` count the ring of the
  key filter from a peak of 1, so a louder key can ring longer than the figure says.
- **A custom `GainCurve` is assumed monotone under `Db::FLOOR`.** The gain tails decide whether a curve still moves under the floor
  from its value there, which a curve that moves and comes back under the floor would defeat.
- **A cell that moves faster than the ring-out keeps a node from idling.** The silent count starts again for every shorter
  figure, so a cell written again and again in the silence leaves only the runner's exact rest to report by. `Filter`,
  `SeriesFilter` and `Crossover` now count what their states carry from an earlier design, in a figure that runs down as frames
  pass, and `Idle` starts its count again as it runs down.
- **The resonators ask for what they store on a slow clock.** `tail_now` reads every stored frame, so a node asks at most
  once a largest block and reports idle up to two of them after the sound is under the floor.
- **The graph has no per-block tail.** This is a limit by design: a node sleeps by its own tail. It reports only that it is
  idle (`Io::report_idle`), so the figure `tail_now` answers is used as yes or no, and nothing downstream learns how long a
  ring-out has left.
- **A string on a glide has no proven tail.** `KarplusStrong`, `WaveguideString` and `BowedString` answer `Tail::Unknown` until the
  glide has reached its target, because the loop changes in time and the lemma for a fixed loop does not cover it.
- **The reverbs have no tail where the lemma has no figure.** `FdnReverb`, `PlateReverb`, `SpringReverb` and `Freeverb` answer
  `Tail::Unknown` where the weighted-norm lemma gives no bound (a modulation that costs more per trip than the decay takes away).
- **The FDN's tail during a line-length move is not a bound of the move.** It is the longer of the figures for the lines where
  they are and where they go, and a line whose length moves is a time-varying loop, outside the lemma.
- **A diode ladder with `tanh` saturation has no bound while it saturates.** The dsp answers `Tail::Unknown` for it, and for
  the state-variable filter with its `Sinh` antisaturator (which has no node here), so a node over one reports idle only once
  every state is exactly 0; a ring gets there because the states are snapped to 0 under `negligible()`, but slowly for a low
  cutoff and a high resonance (about 8.3 million frames for an `f32` diode ladder at 20 Hz and a resonance of 0.99). The
  linear figures fall short. The diode ladder rang past its own by up to 5% at 5 kHz, 18% at 20 kHz and 93 times at 23 kHz
  (4 088 frames against 44, to -40 dB, resonance 0, a peak of 5), at 48 kHz. The state-variable filter rang past its own by
  1% at a peak of 1 and unity drive (1 425 frames against 1 411) and nearly 7 times at a driven peak of 1 000 (12 245 against
  1 796), at 50 Hz to -60 dB. A bound that reads the state and the level would give them a figure.
- **The ladder's and the Sallen-Key filter's tails are proven for their linear regime only.** They state the linearised
  filter's figure when they saturate too. No output rang past it on the grids it was measured on (the ladder reached 93% of
  its figure, the Sallen-Key filter 100%), which is not a proof.
- **A cascade's tail is loose.** The bound of a `Series` is a product of its sections' weights: up to 3 times the ring-out of
  the worst input for a Butterworth cascade up to order 16, and 9 times for 31 third-octave peaking bands of 12 dB, so a node
  over one is called for longer than it needs.
- **The dynamics runners have no tail under offsets.** After a call in which an offset moved a control they state
  `Tail::Unknown`, because the offsets set the knee and the times frame by frame and no figure of the controls bounds them.
  A node asks the tail after a call of offsets of zero, and then reads the controls' figure.
- **`NestedAllPass::tail` is rendered and measured.** The figure is read off a render of the structure and a measured bound, not
  proven.
- **A Thiran all-pass of order 16 never reaches exact rest.** It can sustain rounding noise near 1e-17, so
  `ThiranAllPass::is_at_rest` can stay `false` for ever and a node over it reports by its tail alone.

## The stream sources

- **A chain is not read.** A file appended to another, or an Ogg file with several streams, is refused at open
  (`OpenError::LaterParts`): a source states one length and reads any place of it. Reading a chain whole needs a length of
  all its parts and a seek back into an earlier one, which the decoders do not have.
- **A second native FLAC file appended to the first is left out without an error.** It breaks RFC 9639, and `tutti-flac`
  looks at what follows the last frame only when it decodes that frame in order, so finding it would take reading the
  file at each open.
- **A FLAC file whose format changes opens and fails at the change.** Its length counts every part, and a read that
  reaches the next one fails with `DecodeError::PartEnd`.

## The inlets

- **`rubato`'s `output_delay` is a frame over the delay it gives.** The sinc resampler reports 32 frames at ratio 1 with a
  64-tap sinc and delays its input by 31 (the first call takes a frame more input than it gives); the inlet states 31 as `OUTPUT_DELAY` (a reading in the lead, no declared latency) and
  counts the frame in the ring it needs. Its ratio is output over input, the inverse of the inlet's `ClockRatio`.
- **A drift of exactly 1000 ppm cannot be corrected inside a band of 1000 ppm.** The loop's ratio overshoots `1 + d` by up
  to 22% of `d`, so a producer more than 810 ppm off leaves the loop's model; one past 1000 ppm pins the ratio.
- **The following inlet's output depends on where the blocks are cut.** The ratio follows the fill once per block, so it is
  not given `output_does_not_depend_on_the_cut`; its own tests give the same bits at equal rates and positions within a
  frame for a drifting producer.
- **The beat of pushes against blocks still moves the following inlet's ratio.** The loop reads the fill in whole pushes at
  the start of a block, so a producer's push is seen at the next block start. Where the producer's clock drifts, or the
  lengths are near a whole ratio, the block that sees each push moves slowly through the pattern, and the fill carries a
  sawtooth at the drift's rate, as deep as a block or a push, which the low-pass on the fill passes: about 450 ppm peak to
  peak at 500 ppm of drift in blocks of 64 frames, about 1100 ppm where pushes and blocks are of one length. The cure is
  to time both sides finer than a block, as Adriaensen does ("Controlling adaptive resampling", 2012, section 3.1): the
  writer would take each push's capture time, the node would need the time of its block in the same clock (the driver's
  callback time, which `tutti-graph` does not pass to a node, or a clock read on the audio thread), a delay-locked loop
  ("Using a DLL to filter time", 2005) would smooth each side's times into a count of frames at any instant, and the error
  would be the difference of the two counts. That is a change of the writer's push and of what a node is told.
- **The wavetable's step is made for every frame a control input moves.** `WavetableStep::new` takes a frequency and a position
  and chooses the levels and the waveforms with a `log2`, and the oscillator takes one step a sample, so a frequency or a
  position control input at audio rate costs a `log2` a frame; the dsp offers no cheaper update of a step for a new frequency
  at the same table.
- **No source but the oscillator has `advance`.** The minBLEP oscillator, the wavetable oscillator, the noise and the chaos
  runners cannot move on by a count of frames without playing them. It would not change the sources, which report idle only at
  an amplitude of 0, where nothing moves.
- **`Fold` has no per-channel gain control.** It is a matrix built once; a fold that follows a cell (a downmix level an app moves)
  would be a new node over `FoldLevels`, built again at a control's value.
