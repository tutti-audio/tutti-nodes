# tutti-nodes-idle

When a tutti node may report idle.

A node reports idle (`Io::report_idle`) once its input has been silent for longer than it keeps ringing, and the renderer then skips it, with silent outputs, until an input has sound again. `RingOut` is the count: it is built from a `tutti_units::Tail`, takes one `after(input_silent, frames)` per block, and returns `true` once the input has been silent for at least the tail.

| Tail | `after` returns `true` |
|---|---|
| `Tail::None` | on the first silent block |
| `Tail::Finite(n)` | once `n` frames of silence have been counted |
| `Tail::Unbounded`, `Tail::Unknown` | never |

A block with sound starts the count again. Reporting idle also means the outputs stay exactly `+0.0` and the node's state stays where it is, so a node that rings out in a recursive state clears that state when it reports idle, which makes a skipped call and a call on silence give the same bits.

```rust
use tutti_nodes_idle::RingOut;
use tutti_units::{Samples, Tail};

let mut ring = RingOut::new(Tail::Finite(Samples::new(100)));
assert!(!ring.after(true, Samples::new(64)));
assert!(ring.after(true, Samples::new(64)));
```

The crate is `no_std` and depends on `tutti-units` only.
