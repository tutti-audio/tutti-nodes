# The tutti-nodes Reference

This is the specification of the conventions every node of this repository follows. A requirement is a numbered statement
with an anchor and a *Test* line that names the tests that show it. The [Contributor Guide](../../dev-guide/src/README.md)
says how the crates are built, why they are shaped as they are, and how to test a change.

- **[Node conventions](conventions/node-conventions.md)** states what a control is, how a control input moves it, when a
  node reports idle, and what a node does with sound, silence, a NaN, a block and its latency.
- **[MIDI node conventions](conventions/midi-node-conventions.md)** states how a node driven by MIDI reads its events.

"Shall", "shall not", "should" and "may" are used as in BCP 14 (RFC 2119, RFC 8174). A requirement is numbered `N1`, `N2` and
so on in the node conventions and `M1`, `M2` and so on in the MIDI node conventions; its id is an HTML anchor, so it is
linked as `conventions/node-conventions.html#n1` or `conventions/midi-node-conventions.html#m1`. A number is never reused or
renumbered; a retired item stays in place marked "retired: why". Each requirement ends with a *Test* line: the tests that show it,
by name, in the crate the test lives in. A test pins an analytic figure, a spec value or an invariant; it never compares one
render with another render of the same code, and it can fail. The script `docs/check-tests.sh` checks that every test named
exists.

The terms of the node interface (node, port, block, output frame, in-place port) are those of the
[tutti-graph-node](https://github.com/tutti-audio/tutti-graph) documentation. A *control* is defined here.
