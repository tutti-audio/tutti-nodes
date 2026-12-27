# Changelog

## Unreleased

- **Breaking:** `InstrumentVoice` has no `reset_controls`: a note that loses a value of its own is told what stands in its place through `control`, and `VoiceChannel::controllers` is a `ChannelSettings`.
