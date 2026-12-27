# Changelog

## Unreleased

- A glide takes its time from the settings as they act: a Portamento Time that a Controller Destination Setting routes glides as at the channel's start.
- After a `translate` that gives `None`, `changes` says what that part of a sequence changed, and the next message's changes do not.
- `VoiceAllocator::acting_channel` gives a channel's settings as they act, a routed controller and its LSB at their start.
- **Breaking:** a note's start says its pitch and pressure: `VoiceCommand::Start`, `VoiceCommand::Retarget` and `NoteStart` have `own_pitch` and `pressure`, `NoteVoice::retarget` takes a `VoicePitch` and the pressure, and no `Control` follows for what the note already had of those.
- **Breaking:** the notes, controllers, zones and tuning are read by `tutti-midi-receiver` and `tutti-general-midi`'s receivers. `VoiceAllocator::channel` returns `ChannelSettings` and `NoteControl` is the receiver's, its pitch a key and a bend; `changes` returns the receiver's `Changes` and `acting_controller` the value a controller acts at. `PerNoteState`, `ControllerState`, `ResetControls` and `FrameClock` of this crate are gone (`FrameClock` is `tutti-midi1`'s, re-exported).
- **Breaking:** `VoiceCommand::Cleared` takes the place of `ResetControls`: a note that loses a value of its own is told what stands in its place.
- A note put out with its key still down, as by a fifth strike of one key, has its voice cut; All Sound Off and a channel that changes zone cut its voices.
- A Member Channel of an MPE zone has its bend in each of its notes, not in `channel_pitch`, which has its tuning alone.
- An allocator keeps `polyphony + 128` notes; keys past them are counted in `losses`.
- An allocator reads NRPN (SoundFont's generators are set by it).
- `VoiceConfig::modes` says what an instrument of those rules does with General MIDI.
- A MIDI 2.0 Note On at velocity 0 starts its voice at velocity 0, not 1: the instrument's velocity curve says how the softest note sounds.
- The crate is `tutti-voicing` of tutti-midi under its new name.
- `MasterGain` and `master_gain` are gone: `master` gives the levels, and the instrument applies them.
- `VoiceAllocator` with `VoiceConfig`, `Patch` and `VoiceCommand`: poly, mono and legato voice allocation with stealing, exclusive groups, sustain and sostenuto, portamento, the channel controllers, registered parameters, per-note controllers, the MIDI Tuning Standard and the Universal System Exclusive messages an instrument reads.
- `VoiceTable` and `NoteVoice`: the commands carried out on preallocated voices.
- `VoicePitch`: the pitch of one voice, from its key, the tuning of the key and a pitch of its own.
- `PerNoteState` and `NoteId`: the MIDI 2.0 per-note state, for a host that allocates no voices.
- MPE zones on input (MPE 1.1, or another `Layout` such as the MPE Profile's) and Active Sensing.
- `Holds`, `Controller`, `Phase`, `Master`, `tuning::Capacity` and `tuning::Count`.
