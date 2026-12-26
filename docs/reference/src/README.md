# The tutti-nodes Reference

A *node* is one box in an audio graph (a filter, an oscillator, a meter), and tutti-nodes is a library of
them. This book states the conventions every node follows, so that a family of nodes behaves alike.

Each requirement is a numbered rule with an anchor and a *Test* line that names the tests that show it. The
[Contributor Guide](../../dev-guide/src/README.md) says how the crates are built, why they are shaped as they
are, and how to test a change.

- **[Node conventions](conventions/node-conventions.md)** says what a control is and how a control input moves
  it, when a node reports idle, and what a node does with sound, silence, a NaN, a block and its latency. Then
  it gives the figures of each family.
- **[MIDI node conventions](conventions/midi-node-conventions.md)** says how a node driven by MIDI reads its
  events.

## How to read a rule

- "Shall", "shall not", "should" and "may" are used as in BCP 14 (RFC 2119, RFC 8174).
- A requirement is numbered `N1`, `N2` and so on in the node conventions, and `M1`, `M2` and so on in the MIDI
  node conventions. Its id is an HTML anchor, so it is linked as `conventions/node-conventions.html#n1` or
  `conventions/midi-node-conventions.html#m1`.
- A number is never reused or renumbered. A retired item stays in place, marked "retired: why".
- The *Test* line names tests by function name, in the node conventions with the crate each lives in. A test
  pins a figure from theory, a value from a specification or an invariant. It never compares one render with
  another render of the same code, and it can fail. The script `docs/check-tests.sh` checks that every test
  named exists.

The terms of the node interface (node, port, block, output frame, in-place port) are those of the
[tutti-graph-node](https://github.com/tutti-audio/tutti-graph) documentation. A *control* is defined at the top
of the node conventions.
