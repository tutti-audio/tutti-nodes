# Writing a node

This page walks through a node from the dsp type to the tests. An effect node is written on
`tutti-nodes-effect`; anything else is written by hand.

## Before you start

The algorithm has to exist in tutti-dsp. Find its runner and read what it states: its parameters and their
ranges, its latency, its *tail* (how long it keeps sounding after the input stops) and whether it can say it
is at rest. Your node passes those on. If something is missing, add it in tutti-dsp first.

## An effect node

For a node with one signal input, perhaps a side chain, one output, and controls that are numbers or
choices. The gain node (`crates/tutti-nodes-gain`) is a small complete one, and the crate page of
`tutti-nodes-effect` has one whole in a page.

1. **The controls.** A struct of `tutti_param::Param<U>` cells deriving `Controls` and `EffectControls`.
   Each number says its law and range, `#[control(Linear, LOW..=HIGH)]`, with `per_frame` where the
   effect applies the modulation itself.
2. **The state.** What runs on from one block to the next: a dsp type that is a `StatefulProcessor`,
   or `NoState`.
3. **The sound.** An `AudioEffect`: `set_controls` takes new values, `process` writes a part of a block.
4. **The node.** What the app has, deriving `AudioEffectNode`: its controls, its channels and
   `new_effect`, which may allocate.

The runner declares the ports, reads the controls on the 16-frame grid, skips silent blocks and wakes.
There is nothing about rest to write: the state's `tail`, `is_at_rest` and `advance` decide it, so test
them with `check_stateful_processor` of `tutti-dsp-processor`, then the node as below.

## A node written by hand

A node cannot take that form if it has no signal input or more than one, several outputs, events,
readings or a published value, or if it holds a level while it rests and goes on putting it out (a
skipped effect puts out silence).

### The parts


A node has three types.

1. **The controls.** A struct of cells (`tutti_param::Param<U>`, one for each setting, typed in its unit),
   deriving `tutti_param::Controls`. The app keeps it and writes to it from any thread.
2. **The node.** What `new` returns beside the controls. It keeps a clone of each cell and its construction-time
   choices, and implements `Node<F>`.
3. **The processor.** What `prepare` builds. It does the work, on the audio thread.

`new` returns `(node, controls)`. What the app only reads (counts, meters) goes in a `readings` field of the
value it gets back. An instrument gives its losses as one value from `losses()`.

### `prepare`: declare the ports

Build the declaration on `tutti_graph_controls::Ports`, in the order your documentation gives: signal inputs
first, then control inputs, then outputs.

- `Control::declare(&mut ports, cell, law, range)` adds a control input for a cell. `law` says how the
  input moves the value (`LinearLaw`, `OctaveLaw` or `DecibelLaw`) and compiles only for a unit it fits, and
  `range` is what the node can play.
- `ports.choice(cell)` is for a choice or a switch, which has no input.
- `ports.finish(processor)` wraps the processor so that a write to any cell wakes a sleeping node. There is no
  other way from a `Ports` to a processor.

Allocate every buffer here. A published value (a transport, a curve, a response) gets its reader here too,
through `PublishedValueReader::new`, `Setting::reader` or `PrepareContext::reader` (N110). A value
the app changes and wants to see taken, too big for a cell, is a `Setting` (N131).

### `process`: one block

`process` must not allocate, lock, wait or log. In order:

1. Ask `idle.is_first_call()`, then call `idle.start_block(first, frames)`. It answers how many frames the node
   was skipped for. Move on whatever counts frames (a phase, a chunk) by that many.
2. Read the controls at the points of the grid (`Grid::new(GRID).reads(..)`), or hand the control input to the
   runner as a per-frame signal (`Control::modulation`). Make a new design only when a value moved
   (`DesignedValues::update`).
3. Run the runner. Write every sample of every output (N9). Views and runners return a `Result`;
   `run_range` gives a silent fallback.
4. Say whether the node can sleep. `idle.rest(quiet, frames, clear)` counts silent frames against the tail and
   clears the state in the call that reports. A runner that says itself when it is at rest, or that is cleared
   once and moved on by `advance`, takes `idle.rest_runner`. Then call `io.report_idle()`.

Read every cell in every state from which the node can report idle. A cell that is not read wakes the node for
ever.

The rules that are easy to get wrong:

- **Skipping must change no bit** (N8). Clear in the call that reports, or name the value the output rests at
  (N113).
- **The cut must change no bit** (N15). Read on the grid counted from frame 0 of the graph's outputs, never
  from the start of a block.
- **The tail is the dsp's** (N7), at `Idle::FLOOR`. Do not estimate one.
- **`Idle::new` takes the latency you declare** (N7, N12), beside the tail.
- **A NaN or infinity** passes through once and is then cleared (N10).

## Then test and list it

1. Add an entry to the table of nodes (`testing/tutti-nodes-contract/tests/table/table.rs`), with the latency
   and where the figure comes from (N111). `docs/check-nodes.sh` fails without it.
2. Run the contract's checks on the node, in your crate's test binary, with a cell that moves.
3. If the node has cells and can sleep, add a `skip_write` module: a write made while it is skipped is heard.
4. Pin the figures: what the node shall measure, from theory or a specification.
5. Write the crate page, the README row in CONTRIBUTING.md, and a rule in the
   [Reference](../../reference/src/README.md) if the node makes a new promise.

[How to test](testing.md) has the details.
