# The crates and their layering

| Level | Crate | Depends on (of this repository) |
|---|---|---|
| 0 | `tutti-nodes-control` | none (std; depends on `tutti-graph-node`) |
| 0 | `tutti-nodes-idle` | none (`no_std`) |
| 0 | `tutti-nodes-tap` | none (std; depends on `tutti-graph-node`) |
| 1 | `tutti-nodes-filter` | `-control`, `-idle` |
| 1 | `tutti-nodes-oscillator` | `-control` |
| 1 | `tutti-nodes-gain` | `-control`, `-idle` |
| 1 | `tutti-nodes-dynamics` | `-control`, `-idle` |
| 1 | `tutti-nodes-delay` | `-control`, `-idle` |
| 1 | `tutti-nodes-envelope` | `-control`, `-idle` |
| 1 | `tutti-nodes-resonator` | `-control`, `-idle` |
| 1 | `tutti-nodes-synthesis` | `-control` |
| 1 | `tutti-nodes-distortion` | `-control`, `-idle` |
| 1 | `tutti-nodes-modulator` | `-control` |
| 1 | `tutti-nodes-convolution` | `-control`, `-idle` |
| 1 | `tutti-nodes-reverb` | `-control`, `-idle`; `-convolution` behind `fft` |
| 0 | `tutti-nodes-inlet` | none (std; depends on `tutti-graph-node`; the one crate that names `rubato`) |
| 1 | `tutti-nodes-meter` | `-control` |
| 1 | `tutti-nodes-feedback` | none |
| 1 | `tutti-nodes-spatial` | `-control`, `-idle` |
| | `tutti-nodes-contract` (`testing/`, never published) | none; dev-dependency of every node crate |

A crate's directory says what it is. The top level of `crates/` holds the crates with no node, which the families share
(`tutti-nodes-control`, `tutti-nodes-idle`); `crates/audio/` holds the node families, one crate each; `testing/` holds what
is never published. A new crate goes where this rule puts it, and the workspace's `members` globs find it there.

A node crate holds adapters. It owns the cells of its controls, reads its ports through `Io`, calls a runner of tutti-dsp
and states the runner's latency in its `Declaration`. Nothing a runner computes (a coefficient, a tail, a wave) is
re-derived here.

The level-0 crates are the two rules every node shares. `tutti-nodes-control` is a control (`Control`: the cell, its control
input on the node's `Declaration`, the range), how an input moves it (`tutti-dsp-interpolation`'s `Offset`), the input as a runner's per-frame signal (`Control::modulation`), a choice or a switch read on that grid with no control input (`Setting`), the grid it is read on (`Grid`,
`run_range`) and the record of the values a design was made for (`Aimed`). It is std and depends on the node interface,
because a `Control` adds a port to a `Declaration` and reads an `AudioInputs`. `tutti-nodes-idle` is `RingOut`, the count,
and `Idle`, the rule that clears the node's state in the call that reports, keeps the report against a tail that grows after it and says how many frames the renderer skipped; `rest` clears in every call that reports, and `rest_at` clears once and reports as well when the dsp runner says it is at rest (`is_at_rest`); it takes the block's length and whether it was
quiet, never an `Io`, so it stays `no_std`, depends on `tutti-units` only and builds for `x86_64-unknown-none`. A node crate
reports idle on its own `Io`.

Every crate of an upstream repository takes one revision (`tutti-units` with `tutti-param`, `tutti-buffers`,
`tutti-graph`, `tutti-dsp`, `flush-denormals`), which is the one the graph and the dsp crates build against. The `package`
job of CI checks it.

The contract crate depends on `tutti-graph-node` with its `testing` feature, which a shipped build never turns on, so the
node crates take it only as a dev-dependency.
