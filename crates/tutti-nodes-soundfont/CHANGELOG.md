# Changelog

## Unreleased

- **Breaking:** `running()` replaces `applied()` on the handle. It returns a `Running`: the number of the bank new notes sound, and the first frame a block ran with it. Nothing is running before a block has.
- A note's own pitch and pressure are read at its start, and a glide aims at them from there.
- A controller that a Controller Destination Setting routes reads at the channel's start value in the bank's modulators, whatever its number (General MIDI 2 section 4.6.2): a routed reverb send reads 40, not 0.
