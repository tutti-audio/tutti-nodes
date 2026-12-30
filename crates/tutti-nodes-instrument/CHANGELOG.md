# Changelog

## Unreleased

- **Breaking:** `tutti-voice-allocation` is taken from tutti-midi-effects, where it now lives; a crate that names it beside this one takes it from there too, at the same revision.

- The `serde` feature saves `EffectSettings`.
- **Breaking:** an instrument is made with an `InstrumentConfig` (`voices`, `group`, `channel`, `tuning`), or a `VoiceConfig` as before. `Instrument::with_group`, `with_channel` and `with_tuning` are gone.
- **Breaking:** what an instrument has lost is read by `InstrumentControls::losses`, an `InstrumentLosses`; `InstrumentReadings` is gone. `missing` is in `Samples`.
- `InstrumentPatch::take_work` lets a patch hand the graph background work, which the instrument returns from `Node::take_work`.
- **Breaking:** `PatchReader::read` takes the block's first frame of the node's output, so that a reader can say since which frame it plays what it reads.
- A voice reads a controller that is part of a MIDI 1.0 parameter sequence at its own frame.
- **Breaking:** `VoiceChannel::controllers` gives the settings as they act: a controller that a Controller Destination Setting routes, and its LSB, read as at the channel's start, in a `ChannelStrip`'s volume, expression, pan and sends too. `Modulation::routed` is gone.
- **Breaking:** an `InstrumentVoice` is retargeted with a `VoicePitch` and the pressure, and its `NoteStart` says the note's own pitch and pressure: a glide aims at them from its start.
- **Breaking:** `InstrumentVoice` has no `reset_controls`: a note that loses a value of its own is told what stands in its place through `control`, and `VoiceChannel::controllers` is a `ChannelSettings`.
