# Changelog

## Unreleased

- **Breaking:** `tutti-voice-allocation` is taken from tutti-midi-effects, where it now lives; a crate that names it beside this one takes it from there too, at the same revision.

- A node prepared offline reports a sample that fails to read, once, as an error of the node with its name. Before, an offline render went on with the voices silent past memory and reported nothing.
- **Breaking:** `soundfont_instrument` takes a `SoundFontConfig`, and no `VoiceConfig` or `InstrumentConfig`. Its default makes Channel 10 a Rhythm Channel, so a General MIDI file plays its drums, and has 64 voices. `serde` (off by default) saves it.
- `SoundFontControls::fork` returns another node with the bank set last, the config the node was made with and the level as they are now.
- **Breaking:** `SoundFontHandle` is `SoundFontControls`.
- **Breaking:** what the instrument has lost is read by `SoundFontControls::losses`, a `SoundFontLosses`, in place of its `readings`. `missing` is in `Samples`.
- `SoundFontControls` is `Clone`, and `set` takes `&self`: a clone controls the same node.
- **Breaking:** the node hands the graph one background work, from `Node::take_work`, which lets a newly set bank in, lets go of one no note sounds and reads the pages of streamed banks. `SoundFontHandle::collect`, `SoundFontHandle::feeder` and `SoundFontFeeder` are gone, with the re-exports of `FeedError`, `SourcePanicked` and `VoiceFilled`. Run the graph's work. A sample that fails to read is reported once, as a `WorkError` with its name; `SoundFontControls::retry` opens it again, and `SoundFontControls::page_bytes` says what the pages take.
- **Breaking:** `running()` replaces `applied()` on the controls. It returns a `Running`: the number of the bank new notes sound, and the first frame a block ran with it. Nothing is running before a block has.
- A note's own pitch and pressure are read at its start, and a glide aims at them from there.
- A controller that a Controller Destination Setting routes reads at the channel's start value in the bank's modulators, whatever its number (General MIDI 2 section 4.6.2): a routed reverb send reads 40, not 0.
