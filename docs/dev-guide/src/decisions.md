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

The rule for a node that retargets a runner is a grid: once per block while every control input is silent, otherwise every
16 frames, at the input's value at the first frame of the stretch; a node whose runner takes its control per frame reads it
at every frame.

## 2026-12-21: the session is out of scope

The nodes work on the graph alone. There is no list of controls (`Controls`), no uniform address for a control and no session
API in this repository: a node's constructor returns the node and a typed handle of its cells (`SvfControls`,
`OscillatorControls`), and the session decides how to name and address them. The crates depend on the node interface and on
the dsp crates, never on the session, so the session can be built above them later without a change here.
