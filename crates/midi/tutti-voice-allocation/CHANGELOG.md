# Changelog

## Unreleased

- `VoiceAllocator` with `VoiceConfig`, `Patch` and `VoiceCommand`: poly, mono and legato voice allocation with stealing, exclusive groups, sustain and sostenuto, portamento, the channel controllers, registered parameters, per-note controllers, the MIDI Tuning Standard and the Universal System Exclusive messages an instrument reads.
- `VoiceTable` and `NoteVoice`: the commands carried out on preallocated voices.
- `PerNoteState` and `NoteId`: the MIDI 2.0 per-note state, for a host that allocates no voices.
- MPE zones on input (MPE 1.1, or another `Layout` such as the MPE Profile's) and Active Sensing.
- `mpe::IdleLongest`: the Member Channel a `tutti_mpe::sender::Sender` gives each note of an MPE output.
- `Holds`, `Controller`, `Phase`, `MasterGain`, `tuning::Capacity` and `tuning::Count`.
