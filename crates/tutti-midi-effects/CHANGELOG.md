# Changelog

## Unreleased

- `MidiClipConfig` holds no notes, and the `serde` feature saves it; the notes are saved as a MIDI Clip File.
- `ClipTimeline::to_clip`: the notes as a MIDI Clip File, with the config to save beside it, so that the same notes play when it is loaded.
- `ClipTimeline::end`: the beat of the last packet.
- `Transpose`, a shift of every note by semitones (`Transposition`), as a `NoteEffect`.
- `ChannelMap` with `Routes`, and `MidiFilter` with `Pass` and `Kind`.
- `VelocityLaw` and `Exponent`: the velocity of each Note On by a power, a factor, an offset or a fixed value.
- `NoteEffect` with a `NoteMap`, on the sender of `tutti_ump::sender`, which keeps the output note of every sounding input note; `NoteMap` and `Counts` are that module's.
- `Scheduler` and `SchedulerFull`: a queue of a fixed capacity of events to come, by frame.
- `Arpeggiator` (`ArpSettings`, `Pattern`) and `NoteRepeat` (`RepeatSettings`): the keys that are down played at the steps of a `StepClock`, free or on a transport's grid (`StepTiming`).
- `MidiDelay` (`DelaySettings`, `DelayTiming`): each note again at an interval in time or beats, weaker each time.
- `ClipPlayer` chases with the General MIDI 2 MPE receiver: a jump sends what the output lacks of the state at the new position, MPE zones among it, and a stop returns what the output was sent, over calls where it is large. Volume and the other pairs go as both halves.
- `Arpeggiator`, `NoteRepeat`, `MidiDelay` and `ClipPlayer` give what ends their sounding notes by `for_each_release`, before named `releases`, as the `Relay` and `Record` of `tutti_ump::sender` do.
- `ClipPlayer::with_modes` and `ClipTimeline::with_modes` read a clip as the instrument downstream does (`tutti_general_midi`, re-exported): an SFZ instrument is `Modes::Own`. `ClipTimeline::modes` says what a clip was made for.
- `MidiClipConfig` places a clip in a song, and `ClipPlayer::process` takes it with the notes, a `ClipTimeline`. A player sends only inside its clip, ends it one frame before an end it knows of and comes in one frame after a seek or an edit it did not know of while the song plays, so that another clip ends its notes first; it plays all that is on the frame of its start, so a clip split in two plays each note once; where playback starts from a stop no clip sounds, and it comes in on the frame.
