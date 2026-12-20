# The crates and their layering

| Level | Crate | Depends on (of this repository) |
|---|---|---|
| 0 | `tutti-nodes-control` | none |
| 0 | `tutti-nodes-idle` | none |
| 1 | `tutti-nodes-filter` | `-control`, `-idle` |
| 1 | `tutti-nodes-oscillator` | `-control` |
| | `tutti-nodes-contract` (`testing/`, never published) | none; dev-dependency of every node crate |

A node crate holds adapters. It owns the cells of its controls, reads its ports through `Io`, calls a runner of tutti-dsp
and states the runner's latency in its `Declaration`. Nothing a runner computes (a coefficient, a tail, a wave) is
re-derived here.

The level-0 crates are the two rules every node shares. `tutti-nodes-control` is `Offset`, which has no state and no port.
`tutti-nodes-idle` is `RingOut`, which has state and no port. Neither depends on the node interface, so both are `no_std`
and build for `x86_64-unknown-none`; a node crate decides what it does with their answers.

Every crate of an upstream repository takes one revision (`tutti-units` with `tutti-param`, `tutti-buffers`,
`tutti-graph`, `tutti-dsp`, `flush-denormals`), which is the one the graph and the dsp crates build against. The `package`
job of CI checks it.

The contract crate depends on `tutti-graph-node` with its `testing` feature, which a shipped build never turns on, so the
node crates take it only as a dev-dependency.
