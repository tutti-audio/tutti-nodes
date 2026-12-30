# The crates

This page says what kinds of crate there are and where a new thing goes. The table of every crate, with its
level and what it contains, is in
[CONTRIBUTING.md](https://github.com/tutti-audio/tutti-nodes/blob/main/CONTRIBUTING.md), and `cargo xtask
check-layers` holds that table to the manifests.

## Four kinds of crate

**Node families** (`tutti-nodes-<what>`: filter, delay, reverb, meter and so on) contain nodes over one area
of tutti-dsp. A node crate contains *adapters* only. It owns the cells of its controls (the settings an app
moves), reads its ports, calls a runner of tutti-dsp (the object that does the signal processing) and states
the runner's latency. Nothing a runner computes, such as a coefficient, a tail or a wave, is derived again here.

**What the families share** is in crates with no node of their own. How a control works, how a transport is
followed and how a node goes to sleep are in tutti-graph (`tutti-graph-controls`, `-transport`, `-idle`), since a
writer of a node outside this repository needs them too.

- `tutti-nodes-stream` is the background work that loads what the sample players' voices play, with
  [tutti-stream](https://github.com/tutti-audio/tutti-stream).

**What needs no graph** is in [tutti-midi-effects](https://github.com/tutti-audio/tutti-midi-effects), a repository
of its own, which is to the MIDI nodes what tutti-dsp is to the audio nodes: the effects, and
`tutti-voice-allocation`, which an instrument outside the graph takes as it is.

**Test crates** are in `testing/` and are never published: `tutti-nodes-contract` (what the node crates' tests
share beyond `tutti-graph-contract`, the checks every node passes), `tutti-nodes-bench` (benchmarks) and `tutti-nodes-test-plugin` (the plugin that the tests of the
plugin node load).

## Where a new thing goes

- An algorithm goes to tutti-dsp first. The node here only adapts it.
- A fact about a lower crate (a missing method, a table from a specification, a conversion) is added in that
  crate, not worked around here.
- The rules for a note and a channel are the receivers', and the reading of a MIDI packet is `tutti-ump`'s,
  both of [tutti-midi-spec](https://github.com/tutti-audio/tutti-midi-spec). Which voice takes a note is
  `tutti-voice-allocation`'s, of tutti-midi-effects.
- A SoundFont instrument is in the instrument family: `tutti-nodes-soundfont` has no node of its own, only the
  patch and the voice that `tutti-nodes-instrument`'s `Instrument` plays a bank with. It is apart so that an
  instrument without SoundFonts builds no bank code.
- There is no `core`, `common` or `util` crate.

Every dependency on another tutti repository is pinned to one revision, the one tutti-graph and tutti-dsp build
against, or the types do not unify. `cargo xtask check-revisions` reads `Cargo.lock`, so a revision that an
upstream's manifest brings in counts too. The contract crate turns on the `testing` feature of
`tutti-graph-node`, which a shipped build never does, so node crates take it only as a dev-dependency.
