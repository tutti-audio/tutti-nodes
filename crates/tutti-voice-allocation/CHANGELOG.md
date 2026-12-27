# Changelog

## Unreleased

- A MIDI 2.0 Note On at velocity 0 starts its voice at velocity 0, not 1: the instrument's velocity curve says how the softest note sounds.
- The crate is `tutti-voicing` of tutti-midi under its new name.
- `MasterGain` and `master_gain` are gone: `master` gives the levels, and the instrument applies them.
- `VoiceAllocator` with `VoiceConfig`, `Patch` and `VoiceCommand`: poly, mono and legato voice allocation with stealing, exclusive groups, sustain and sostenuto, portamento, the channel controllers, registered parameters, per-note controllers, the MIDI Tuning Standard and the Universal System Exclusive messages an instrument reads.
- `VoiceTable` and `NoteVoice`: the commands carried out on preallocated voices.
- `VoicePitch`: the pitch of one voice, from its key, the tuning of the key and a pitch of its own.
- `PerNoteState` and `NoteId`: the MIDI 2.0 per-note state, for a host that allocates no voices.
- MPE zones on input (MPE 1.1, or another `Layout` such as the MPE Profile's) and Active Sensing.
- `Holds`, `Controller`, `Phase`, `Master`, `tuning::Capacity` and `tuning::Count`.
