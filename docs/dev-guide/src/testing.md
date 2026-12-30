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

## The checks every node passes

The checks are a crate of the graph, [`tutti-graph-contract`](https://github.com/tutti-audio/tutti-graph), whose
documentation says what each asserts, how you feed a node events, sound and knobs, how much it plays, and what it does
not check. Each takes a closure that builds a fresh `Instance` of the node and the `Shape` of its audio inputs, and
returns a `Result`. A test binary that runs them installs `tutti_graph_contract::Counting` as its global allocator.

| Check | Rule, in short | Reference |
|---|---|---|
| `writes_every_output_sample` | Every output sample is written. | N9 |
| `non_finite_input_does_not_latch` | A NaN or an infinity in the input does not stay. | N10 |
| `latency_is_as_declared` | The declared latency is the node's, read as `LatencyBy` says. | N12 |
| `idle_is_honest` | Skipping the node while it reports idle cuts nothing off and changes nothing. | N8 |
| `change_while_skipped_is_heard`, `every_change_wakes`, `event_while_skipped_is_heard` | A write or an event wakes a skipped node. | N8 |
| `silent_control_equals_knob` | A control input marked silent reads the knob. | N3, N16 |
| `output_does_not_depend_on_the_cut` | The same stream cut into blocks of any length gives the same output. | N15 |
| `first_call_equals_silence_before` | A node added later plays as one that was silent until then. | N35 |
| `f32_agrees_with_f64` | The two widths agree within a bound the node states. | N13 |
| `events_stay_within_the_declared_rate` | An event output gives no more than it declares. | N86 |
| `process_does_not_allocate` | No call of `process` allocates or frees. | N11 |

A sink, a node with no output, is read through `Instance::with_readings` and passes the same functions: the cut (N44),
idle (N40), the two widths (N13) and non-finite input (N10) then compare what it reads.

`testing/tutti-nodes-contract` holds only what the tests of this repository share beyond that: what they measure with
(`script`, `played`, `assert_near`, `amplitude`, `tone`, `through_runner`, `frames_to_rest`), the songs of a node that
follows a transport (`song`), MIDI packets and the releases only MIDI nodes give (`midi`), and
`write_while_skipped_gives`, which holds a write to a stated figure.

A test that only reads what a node declares, or why it refuses a config, prepares it with
`tutti_graph_node::testing::prepare_alone`; a test that runs the node takes a `NodeRig`.

Every node also has an entry in the table of nodes (`tests/table/table.rs`, N111): a new node adds one, stating its
processing latency, or `docs/check-nodes.sh` fails. The plugin node's entry is in its own crate (`tests/plugin/table.rs`),
since a plugin is loaded on the main thread and libtest runs every test on another. A sink's entry also names what reads
it (`tests/table/sinks.rs`), and runs the checks of its readings.

An entry runs `check_node` at `f32`, with `f64` beside it and a change of each knob and setting its controls list.
`check_node` runs the checks above that apply to what the node declares, but two: `change_while_skipped_is_heard` and
`event_while_skipped_is_heard`, which take a write or an event that the test states. No entry runs those, so a node
whose write or event must be heard has its own test of it. An entry says what does not fit its node, with the reason: a
check the node does not pass by design (`leaves_out`), that the node never rests (`never_rests`, held to what the check
of idle finds), or the frame a node joins at for the check of its first call (`joins_at`). An entry may set short times
on the knobs (`set`), so that the node rests within the checks' silences.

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

Run the release build of the tests too: the check of allocation counts in release as in debug, and optimized code is
what ships.
