# tutti-nodes-control

How a control of a tutti node is read.

A control of a node is a cell the node owns and an app writes (a `tutti_param::Param<U>`, a value in the control's own unit) and a mono audio input that the node always adds to its declaration, the control input. The value read off the control input is an offset added to the cell, in the control's own unit, so an unwired input (silence, the offset 0) adds nothing and the node never needs to know whether anything is wired. A modulation source (an LFO, an envelope, an automation curve) reaches a control by a wire to its control input, several sources into one input sum as audio does, and the input is audio-rate, so a source at audio rate is frequency modulation.

`Control::declare(&mut ports, cell, offset, range)` adds the control input to the node's `Declaration` and returns the `Control`, which keeps the port the declaration returned, so the node names the port once. `control.at(&inputs, frame)` is the cell moved by the input at a frame and kept inside the range; a silent input reads as the cell without being read.

A choice or a switch (a `tutti_param::Stepped` value: a `bool`, an enum with `#[derive(Stepped)]`) has no control input, since an offset to a choice means nothing: `Setting::new(cell)` is the cell alone, a node reads `value()` where it reads its controls, and records `step()` in the same `Aimed`, so a write is taken at the next grid point and the first call after a skip takes it with the controls.

`Offset` names the three units an offset can be in:

| `Offset` | Result | For |
|---|---|---|
| `Linear` | `value + offset` | a mix, a pan, a time, a resonance |
| `Octaves` | `value * 2^offset` | a frequency |
| `Decibels` | `value * 10^(offset / 20)` | a gain |

An offset that is not finite moves nothing. The range of a control is the node's to give, since only the node knows it (a cutoff stays under Nyquist at the rate it is prepared for), and it is applied after the offset.

```rust
use tutti_nodes_control::Offset;

assert_eq!(Offset::Octaves.apply(1_000.0, 1.0), 2_000.0);
assert_eq!(Offset::Octaves.apply(1_000.0, f64::NAN), 1_000.0);
```

A node whose runner is aimed at a design reads its controls on a `Grid`: the points are the multiples of a step counted from frame 0 of the graph's outputs, so the output does not depend on where the renderer cut the stream, and a block that starts between two points begins with a partial stretch that keeps the previous target. `Aimed` records the values a design was last made for, so the design is made again only when one moved. `run_range` runs a processor over one stretch and leaves silence in it if the processor refuses.

The crate is std and depends on the node interface (`tutti-graph-node`), `tutti-param`, `tutti-buffers` and `tutti-units`.
