# tutti-nodes-control

How a control input moves a control of a tutti node.

A control of a node is two things. One is a cell the node owns and an app writes (a `tutti_param::Param<U>`, a value in the control's own unit). The other is a mono audio input that the node always declares, the control input. The value read off the control input is an offset added to the cell, in the control's own unit, so an unwired input (silence, the offset 0) adds nothing and the node never needs to know whether anything is wired. A modulation source (an LFO, an envelope, an automation curve) reaches a control by a wire to its control input, several sources into one input sum as audio does, and the input is audio-rate, so a source at audio rate is frequency modulation.

`Offset` names the three units an offset can be in:

| `Offset` | Result | For |
|---|---|---|
| `Linear` | `value + offset` | a mix, a pan, a time, a resonance |
| `Octaves` | `value * 2^offset` | a frequency |
| `Decibels` | `value * 10^(offset / 20)` | a gain |

An offset that is not finite moves nothing. The range a control may take is the node's to enforce, since only the node knows it (a cutoff stays under Nyquist at the rate it is prepared for).

```rust
use tutti_nodes_control::Offset;

assert_eq!(Offset::Octaves.apply(1_000.0, 1.0), 2_000.0);
assert_eq!(Offset::Octaves.apply(1_000.0, f64::NAN), 1_000.0);
```

The crate is `no_std` and depends on `tutti-units` only.
