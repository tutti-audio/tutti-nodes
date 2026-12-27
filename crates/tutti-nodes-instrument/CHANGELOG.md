# Changelog

## Unreleased

- **Breaking:** an `InstrumentVoice` is retargeted with a `VoicePitch` and the pressure, and its `NoteStart` says the note's own pitch and pressure: a glide aims at them from its start.
- **Breaking:** `InstrumentVoice` has no `reset_controls`: a note that loses a value of its own is told what stands in its place through `control`, and `VoiceChannel::controllers` is a `ChannelSettings`.
