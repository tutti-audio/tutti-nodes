# How to test

A requirement of the [Reference](../../reference/src/README.md) is shown by a test, and its *Test* line names it. This
page says what makes a test worth keeping here, what the contract crate checks for every node, and which commands to
run.

## The rules

- **A test pins an analytic figure, a spec value or an invariant.** The gain of a low-pass at its cutoff is `Q`. The
  period of a 1 kHz sine at 48 kHz is 48 frames. `10^(20/20)` is 10.
- **A test never compares one render with another render of the same code.** Where two renders are compared, one side is
  built from a different path to the same figure (a control input of +1 octave against a cell at twice the cutoff), or
  the oracle is the dsp crate used directly (the dsp `Filter` over the same signal).
- **A test must be able to fail, and a deliberate break proves it.** Before a test is kept, break the code it covers (flip a
  sign, drop a clamp, change a constant) and see the test fail; restore the code. A test that cannot fail is deleted.
- **A test of an area is one binary.** The integration tests of a crate are `tests/<area>/main.rs`, one `mod` per file.
- **No test-only public API.** A helper for tests lives in `testing/tutti-nodes-contract` or in the test binary, built on
  the public API.
- **A test never asserts wall-clock time.**

## The contract

The *contract* is the set of checks that every node passes, in `tutti-nodes-contract`. You give a check your node and
it plays signals through it on a rig that drives one node (`NodeRig`). Each takes `make`, a closure that builds a fresh
`Instance` of the node, the `Shape` of its audio inputs (how many are signals and how many are control inputs) and a
`RenderConfig`; it panics with a message that names the rule. A node under test has audio inputs, audio outputs, event
inputs, event outputs and in-place ports. An in-place audio port is a signal of the `Shape` that comes after the signal
inputs, and an output after the audio outputs; an in-place event port is an event input and an event output the same way.

The checks that compare outputs compare the events of the event outputs with them, exactly: the same packets, word for
word, at the same frames, port by port in the order the node gave them. A `bound` is for samples; no event may differ.
This covers `idle_is_honest` (which also refuses an event that comes after a report while every input stays quiet),
`write_while_skipped_is_heard`, `every_cell_wakes`, `event_while_skipped_is_heard`, `silent_control_equals_cell`,
`output_does_not_depend_on_the_cut`, `first_call_equals_silence_before` and `f32_agrees_with_f64`. These,
`process_does_not_allocate` and `events_stay_within_the_declared_rate` refuse a case in which an event output gives no
event. `write_while_skipped_gives` states a figure of samples and refuses a node with an event output. The checks of
written samples, of non-finite input and of the latency of an impulse read audio alone; the latency of an event has
checks of its own.

| Check | Rule | Reference |
|---|---|---|
| `writes_every_output_sample` | The rig fills every output with NaN before a call, so a sample the node did not write is not finite. | N9 |
| `non_finite_input_does_not_latch` | A block of NaN, of +infinity and of -infinity on the signals, then on the control inputs, is followed by finite output. | N10 |
| `impulse_arrives_at_latency` | An impulse at frame 37 first appears at 37 plus the declared latency. The node's response to an impulse must start at once, which a node with an attack of its own does not. | N12 |
| `impulse_is_centred_on_latency` | The energy centroid of the response to an impulse at frame 37 is at 37 plus the declared latency, to within half a frame: for a symmetric (linear-phase) response, whose latency is its centre and which answers before it. | N12 |
| `event_arrives_at_latency` | An event at frame 37 of the first event input gives its first event at 37 plus the declared latency. | N12 |
| `events_are_centred_on_latency` | The mean frame of the events an event at frame 37 gives is at 37 plus the declared latency, to within half a frame: for a node that answers on both sides of its latency. | N12 |
| `idle_is_honest` | The rig runs the script twice with an input of exact zeros marked silent (`silence_audio_input`): with `honour_idle` on it skips a block when the node reported idle, every input is silent and no event arrives, with it off it calls every block. The outputs are the same bits, and the summary says how many blocks were skipped, so a node that can idle asserts that some were. The run that calls every block is also read against the idle floor: the last frame of a call that reports and every frame after it while the inputs stay silent and no event arrives are within 1e-5 of the loudest output (and of 1.0), which catches a report that comes before the ring-out. The comparison is exact to the bit, and the nodes that rest away from the clear are compared with a node that is never skipped (`skipping_equals_running` of the dynamics tests), which the contract's pair of runs (both clear at the same call) cannot tell from one that cleared to the wrong gain. | N8 |
| `write_while_skipped_is_heard` | A node is rendered until it has reported idle, a cell is written while its calls are skipped, 1, 2, 3 and 100 blocks before the sound, and the node must be called in the write's block. Its output from there on is that of the same node called in every block with the same write at the same graph frame, within a stated bound. The check fails if the node was not skipped before the write (nothing would be tested) or if the write changes nothing (nothing would be compared). A source, whose stream stands by whether its amplitude input is marked silent, is compared with one whose silent inputs are marked (`with_marked_reference`). | N8 |
| `write_while_skipped_gives` | As the check above, against a stated figure in place of the called node, for a write whose result has a closed form (a carrier's frequency: the old one up to the write's block, the new one from it on). The figure is given the frame of the write. | N8 |
| `every_cell_wakes` | Each of a node's cells alone is written while it is skipped, 1, 2 and 200 blocks before the sound. It is called in the write's block, gives the bits of the node called in every block, and after the 200-block write is skipped again before the sound (unless the write itself makes it sound). The list of writes must be as long as the declaration has control inputs plus the settings the test states, and a test builds it by destructuring the node's controls with no `..`, so a new cell does not compile until it has a write. | N8 |
| `event_while_skipped_is_heard` | A node is rendered until it has reported idle and an event is added at one of its event inputs, 1, 2, 3 and 100 blocks before the sound, at the first, a middle and the last frame of its block. Before the event's frame the output is bit for bit that of the node without the event; from the block on it is that of the same node called in every block, within a stated bound. The check fails if the node was not skipped before the event's block or if the event changes nothing. | N8 |
| `silent_control_equals_cell` | A control input marked silent and the same zeros not marked give the same bits. | N3, N16 |
| `output_does_not_depend_on_the_cut` | The same stream cut into blocks of 1, 7, 16, 17, 64 frames and the longest gives the same bits, with the control inputs silent (marked and not) and with noise on them. The cells do not move. | N15 |
| `first_call_equals_silence_before` | A node first called at graph frame N gives the bits of the same node called from frame 0 with silence on every input up to N, over 16384 frames with the control inputs silent and with noise on them. The nodes that sweep or count frames, and the spatial nodes that have cells, run it at N = 3 and N = 1003; a generator, whose phase or stream starts when it is added, does not and its tests say so. | N35 |
| `f32_agrees_with_f64` | The `f32` and the `f64` node play the same stream within a bound the node states. | N13 |
| `events_stay_within_the_declared_rate` | Over 16384 frames in blocks of 1, 16 and the largest, no push is refused, and no event output holds more events in any window of the largest block than the rate the graph would compute for it were each input's rate the most events the case sends it in one window. The rig alone gives an input the rate of one event a frame, so a node that gives more events per event than it declares would be refused nothing there. | N86 |
| `process_does_not_allocate` | The script runs inside `assert_no_alloc`, once with the control inputs silent and once with noise on them, and then a script of sound, a long silence and sound again with the idle reports honoured. The test binary installs `assert_no_alloc::AllocDisabler`; with another global allocator the check passes whatever the node does. | N11 |

### The checks of a sink

A *sink* is a node with no output (a meter, a tap). It has no audio and no event output, so the checks above that compare outputs would compare nothing. Its
checks take `make`, which builds a `Sink`: an `Instance` and a closure that reads what the node has published, called after
every call of the node. A `SinkReading` names its slot, the graph frame it is stamped with, its value and how it is compared
across cuts (`Combine`): `Latest`, the value at the frame it is stamped with; `Largest`, the largest over a stretch (a peak of
a block); `Each`, an item of a stream. Each check refuses a sink that gives no reading and a node with an output.
`process_does_not_allocate` applies to a sink as it stands.

| Check | Rule | Reference |
|---|---|---|
| `readings_do_not_depend_on_the_cut` | Noise is played in stretches of `meet` frames, each cut into blocks of 1, 7, 16, 17, 64 frames and the longest, with inputs of zeros marked silent and not. At the end of each stretch the readings are the same, stamps and values. | N44 |
| `idle_reports_keep_the_readings` | The script is played with the idle reports honoured and dropped; after every block the readings are the same, so a sink that is skipped while a reader expects its stamp or stream to go on fails. | N40 |
| `f32_readings_agree_with_f64` | The two widths publish the same stamps after every block, with values within a bound the sink states. | N13 |
| `non_finite_input_leaves_readings_finite` | A block of NaN, of +infinity and of -infinity on the signals, then on the control inputs, is followed by readings that are neither NaN nor +infinity. | N10 |

Every check runs through `NodeRig` and nothing else: the contract has no driver of its own. `NodeRig` marks an input silent,
honours an idle report, reads an output the node marked silent and did not write as zeros, and each call runs under
`flush_denormals::with_no_denormals`, as the renderer does.

A node whose event outputs are another program's, a plugin's, may give no event in a case: its `Instance` says so
(`with_quiet_event_outputs`), and a check then panics when an output gives one, where it otherwise panics when one gives none.

A node's `Instance` can carry a `tweak`, called with the block's index before each block, which writes the node's cells. The
checks then also cover a cell that moves, in blocks where the control inputs are silent and where they are not;
`output_does_not_depend_on_the_cut` does not call it, because a cell written between blocks moves the stream at a block, and
where the blocks end is the cut. A `with_tweak_at(frame, ..)` writes at a frame instead: the rig splits the block `frame` falls
inside, so the write lands at that frame whatever the blocks are, and the check of the cut calls it. The events of the event inputs belong to the `Instance` (`with_events(port, events)`, a list of `Timed<Ump>` whose offsets
count frames from the first block of the script). A check builds scripts of its own, with its own block lengths, so the events
are stated by frame and each call gets the ones that fall inside it, at their offsets within the call, in the rig's event
slots (`NodeRig::event_input_mut`), as the renderer gives them; the rig never skips a call that holds an event. The checks of
written samples, idle honesty, the cut, the first call and allocation refuse a case that gives an event input no event in the
frames they play. The check of the cut plays 600 frames. The first call check gives neither side an event before the frame of
the first call, where every input is silent. `SkipWrite::resume_frame` is where the sound after the silence starts, for a case
whose node needs an event to sound again.

A `Step` names what each of
up to `MAX_SIGNALS` signal inputs and `MAX_CONTROLS` control inputs reads, and a `Source` may differ by channel
(`Source::Levels`, `Source::ImpulseOn`).

The figures the test binaries share are in the contract crate too: `script`, `played`, `played_unwired`, `assert_near`, `assert_same_after`,
`assert_same_bits`, `bits`, `amplitude`, `tone`, `channel`, `through_runner` and `frames_to_rest` (the frames a dsp runner takes to reach its
exact rest after an impulse under flush-to-zero, the figure a test of a node whose tail is `Tail::Unknown` reports against). A test binary's own `support` module holds what is
about its node, and takes these from the contract.

The contract crate tests itself: each check has a test that a node built to break its rule fails it (`tests/checks`), and
the allocation check has a test that a clean node passes under the allocator (`tests/alloc`). The checks of a node with an
event input are tested with a gate that a note opens (`tests/checks/gate.rs`); the allocation gate aborts the process, so
the test of a node that allocates for an event runs the check in a child of the test binary and reads how it ended.

A test that only reads what a node declares, or why it refuses a config, prepares it with
`tutti_graph_node::testing::prepare_alone`; a test that runs the node takes a `NodeRig`.

Every node also has an entry in the table of nodes (`tests/table/table.rs`, N111): a new node adds one, stating its
processing latency, or `docs/check-nodes.sh` fails. The plugin node's entry is in its own crate (`tests/plugin/table.rs`),
since a plugin is loaded on the main thread and libtest runs every test on another. A sink's entry also names what reads it (`tests/table/sinks.rs`),
and runs the checks of its readings.

A node driven by MIDI passes the same checks, with its events on the `Instance`. `event_while_skipped_is_heard` is its
counterpart of the skipped cell write; the checks of cells (`write_while_skipped_is_heard`, `every_cell_wakes`) apply to a
node that has cells. The contract's `midi` module holds what is about MIDI: the packets a case is written from, and a
node's outputs as streams.

## Commands

```bash
cargo build -p tutti-nodes-test-plugin                    # the plugin the tests of tutti-nodes-plugin load
cargo nextest run --workspace --all-features --locked     # nextest isolates each test
cargo nextest run --workspace --all-features --locked --release  # the release workflow, before it publishes
cargo test --workspace --all-features --doc --locked      # nextest does not run doctests
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
bash docs/check-tests.sh                                  # every test the reference names exists
cargo xtask check-layers                                  # dependencies go down the levels of CONTRIBUTING's table
cargo xtask check-revisions                               # one revision of each tutti-audio repository in Cargo.lock
bash docs/check-nodes.sh                                  # every node has an entry in the table of nodes (N111)
bash docs/check-readers.sh                                # no source builds a reader that names no cell (N110)
mdbook build docs/reference && mdbook build docs/dev-guide
cargo deny check
# The loom models, over the shipped code:
LOOM_MAX_PREEMPTIONS=3 cargo --config 'build.rustflags=["--cfg=loom","-Dwarnings"]' test -p tutti-nodes-convolution --release --test swap_loom
LOOM_MAX_PREEMPTIONS=3 cargo --config 'build.rustflags=["--cfg=loom","-Dwarnings"]' test -p tutti-nodes-control --release --lib
```

The `tutti-nodes-bench` crate under `testing/` has the benchmarks (`cargo bench -p tutti-nodes-bench`). A speed is a
figure of a bench and never a test.

The test profile builds at `opt-level = 1` (`[profile.test]` in the workspace `Cargo.toml`): the tests that run a
reverb or an oversampler over seconds of audio take several times longer unoptimized. Debug assertions and overflow
checks stay on. Each test finishes within 5 s when it runs alone (`cargo nextest run -j 1` prints the time of each).

`tutti-nodes-plugin` tests against the test plugin of `tutti-plugin`. Cargo builds no library of a git dependency by name, so
`testing/tutti-nodes-test-plugin` builds it here; the test program fails, naming the command, when it was not built in the
profile it runs in. The program is also the server its cases load plugins in, so it has no harness of its own but
`libtest-mimic`, which nextest reads.

Run the release build of the tests too: the allocation gate is on in release, because the workspace takes
`assert_no_alloc` without its `disable_release` feature.
