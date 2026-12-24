# tutti-nodes-idle

When a tutti node may report idle.

A node reports idle (`Io::report_idle`) once its input has been silent for longer than it keeps ringing, and the renderer then skips it, with silent outputs, until an input has sound again. `RingOut` is the count: it is built from a `tutti_units::Tail`, takes one `count_block(input_silent, frames)` per block, and returns `true` once the input has been silent for at least the tail.

| Tail | `count_block` returns `true` |
|---|---|
| `Tail::None` | on the first silent block |
| `Tail::Finite(n)` | once `n` frames of silence have been counted |
| `Tail::Unbounded`, `Tail::Unknown` | never |

A block with sound starts the count again, and so does a figure that does not cover the silence counted: a finite figure that `set_tail` states after `Tail::Unknown` or `Tail::Unbounded`, or one shorter than the figure before, counts from the block after the one at whose end it was stated (a longer one keeps the count). A node whose state moves with its signal states `Tail::Unknown` after `rest` in a call with sound. Reporting idle also means the outputs stay exactly `+0.0` and the node's state stays where it is, so a node that rings out in a recursive state clears that state when it reports idle, which makes a skipped call and a call on silence give the same bits.

```rust
use tutti_nodes_idle::RingOut;
use tutti_units::{Samples, Tail};

let mut ring = RingOut::new(Tail::Finite(Samples::new(100)));
assert!(!ring.count_block(true, Samples::new(64)));
assert!(ring.count_block(true, Samples::new(64)));
```

`Idle` is the rule a node follows around the count. The node calls `start_block(first, frames)` at the top of a block and `rest(quiet, frames, clear)` at the end. `rest` runs `clear` (which clears the node's state) in the call that reports, so a report never leaves a state behind, and `take_resumed()` is `true` for the one call that follows a report, for a node that must know its state is clear. While the last call reported, `set_tail` does nothing, so a node that sets the tail in every silent call (as the compressor does) stays idle through the silent calls after a report even when a cell it reads lengthens the tail; a call with sound ends that. The tail comes from the node's dsp type (`Filter::tail`, `Dynamics::tail`), measured to `Idle::FLOOR`, 120 dB down.

```rust
use tutti_nodes_idle::Idle;
use tutti_units::{Samples, Tail};

let mut idle = Idle::new(Tail::None);
let mut cleared = false;
assert!(!idle.take_resumed());
assert!(idle.rest(true, Samples::new(64), || cleared = true));
assert!(cleared && idle.take_resumed());
```

`rest_runner(quiet, frames, &mut runner, Runner::is_at_rest, Runner::reset)` is the rule for a runner that is cleared once and moved on by the frames skipped, or that says itself when one more frame of silence would change no state. A quiet call reports when the tail has run, after clearing the runner, or, if it has not, when the runner is at rest, without clearing it, because the runner rests where the silence leaves it. A node whose rest is not where its clear puts it sets `Tail::Unknown`, so that only the runner reports; one that rests at the clear sets its tail, which reports before a runner that reaches its rest only at the smallest floats. The runner is cleared once, in the call that first reports, and the silent calls after it report again and clear nothing, so a node called through the silence and a skipped one that was moved on by `start_block` (the runner's `advance`) are the same runner. A call with sound ends the report.

`start_block(first, frames)` is the number of frames of the graph's outputs the node was not called for before a call: before the first call every frame from frame 0, and after a call that reported idle the frames from the end of that call. A node whose state counts frames (the phase of an oscillator, a position on a grid of its own) passes it to the dsp's `advance`, so the count is the graph's wherever the node was first called. Call it before `take_resumed()`, which then answers `true` for a first call past frame 0 too, as for the call after a report.

A node that reported is also called when a cell it reads was written (`Processor::wakes`). It moves its runner on by the frames `start_block` answers, on the values it had, and only then reads its cells, so it does what a node called all along does; it takes its cells at once only in a first call past frame 0 (`is_first_call`). The report stands through that call unless the node says `end_report()`, for a value the silence may now act on: `rest_runner` then asks `at_rest` again, with no clear, and reports once it answers `true`. `set_ramping(true)` before a rest keeps that call from clearing and reporting while a clear would cut a ramp short; the silent frames still count.

The crate is `no_std` and depends on `tutti-units` only. It builds for `thumbv7em-none-eabihf`, a target with no 64-bit atomics and no std.
