# Open points

What the first nodes found missing or awkward in the node interface (`tutti-graph-node`) and in the dsp crates. None blocks
a node; each is a change to the crate named.

## tutti-graph-node

- **`NodeRig` cannot flag an input silent.** It pushes every audio input with the silent flag false, so a node never sees
  `audio_input_is_silent` true under the rig, and the silent fast path of a node and its idle report cannot be reached.
  The same holds for `audio_in_place_is_silent`. The contract crate carries its own driver for it.
- **`NodeRig` honours no idle report.** It records `idle_reported` and keeps calling. The renderer's rule (skip while
  idle and every audio input is silent and every event input is empty) is not in the rig, so the contract of boundary-types
  ("honouring or dropping the reports gives the same bits") has no rig-level check.
- **`outputs_finite` treats an output marked silent and left unwritten as not finite**, because the rig's NaN fill stays in
  it. A node that marks an output silent has to write it too, or the rig reports an unwritten sample.
- **A cell write cannot wake a skipped node.** The renderer skips an idle node until an audio input has sound or an event
  input has an event. A node whose output depends on a cell (an oscillator at amplitude 0, whose app then raises the
  amplitude) would stay silent. The oscillator therefore never reports idle. A node that wants to be skipped needs a way
  to be woken by something that is not an input.
- **The grid is anchored at the block's first frame**, so the output of a node with modulated controls depends on how the
  stream is cut into blocks, to within one grid stretch. The graph gives a node `output_frame`, which would let a node anchor
  its grid at a multiple of 16 of the output frame; a node then has to carry the last target across a block boundary.
- **`Source::Constant(f64::INFINITY)` through `Real::from_design` becomes `f64::MAX`**, which is documented but easy to
  miss when a test feeds a non-finite block (`Float::from_f32` keeps an infinity).

## tutti-dsp

- **`Filter` has no in-place form and no range form.** `Filter::process` takes a `Block` with an input and an output, so
  the filter node has an input port and an output port rather than one in-place port, and a retarget every 16 frames needs
  the block sliced by hand.
- **A per-sample cutoff has no ready runner.** `SvfCoefficients::tick` with a state of the caller's own is the documented
  path, but the `Filter` owns its states privately, so a node that wants per-sample control has to give up the filter's NaN
  reset and ramp, and rewrite them.
- **`Filter::tail()` reports to a floor of -60 dB (`TAIL_FLOOR`).** A node that reports idle at that tail cuts a ring-out
  that is 60 dB down, which is audible after loud material. The node asks `Section::tail(floor)` of its target design for
  120 dB instead.
- **`SvfCoefficients<F>` is a `Section` only for `F: Real + Lerp`**, and `Float` of tutti-buffers does not imply `Lerp`, so a
  node generic over `F: Float` needs `Lerp` from `tutti-dsp-interpolation` in its bounds and a dependency on that crate.
  `Real` could require `Lerp`, or `tutti-dsp-section` could re-export `Lerp`.
- **A filter's legal range is not stated.** `Q` accepts anything above zero and `Svf::lowpass` accepts any `Q`, but a `Q` of
  1e-300 or 1e300 is no filter anyone means. The node clamps to 0.01..=1000 and a cutoff to 20 Hz..0.499 of the rate; the
  dsp crate could state a usable range beside the design.
