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
  reports, and `resumed()` says when the next call is the first after a report, so a node cannot report and keep a state.
  The `run_range` helper of D3 stays, because `Block::new` and the runners still return a `Result`, and it gives them one
  silent fallback. The crate holds the count and the rule only; the node reports on its `Io` itself, so `tutti-nodes-idle`
  stays `no_std` and does not depend on the node interface.
- **A key is a kind chosen at construction (D1 and D2).** `Key::Own` or `Key::SideChain`, with the second port declared only
  for a side-chain. D3's fall back to self-keying on a silent key is not taken: a silent key is silence.
- **A steady path (new).** `Aimed` records the values a design was made for, so a node whose control inputs are silent and
  whose cells stay put makes no design at all, with no change of output.
- **Silence is read through the view.** `AudioInputs::is_silent` on the view `Io::audio` returns removes the flag read before
  the borrow and the second pass that tracked it.
- **The dsp has no error branch left in a node.** The node designs with `Svf::*_clamped`, `CompressorCurve::clamped`,
  `clamped_ballistics` and `Dynamics::retarget_clamped`, with the ranges the dsp states (`Svf::cutoff_range`, `MIN_Q`,
  `MAX_Q`, `MAX_THRESHOLD`, `MAX_MAKEUP`), and the idle tail is the dsp type's own (`Filter::tail`, `Dynamics::tail`).
- **The filter crate's cutoff floor is 20 Hz.** `MIN_CUTOFF` narrows the dsp's 1 Hz: a gain at the floor is measurable
  in a test of a few cycles, and every cutoff control of the crate shares the one constant (owner, 2026-12-21).
- **The filter nodes share a runner.** `Runner` holds the grid, the aim of the design, the idle report and the restart after
  a skip; a node gives it an `Aim` (its controls, their ranges and the design they make) and an `Engine` (the dsp processor:
  a `Filter` of a section, or the comb). The analog-circuit nodes (`Ladder`, `DiodeLadder`, `SallenKey`) share one set of cells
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
