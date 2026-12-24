# Changelog

## Unreleased

- `Transpose`, a shift of every note by semitones (`Transposition`), as a `NoteEffect`.
- `ChannelMap` with `Routes`, and `MidiFilter` with `Pass` and `Kind`.
- `VelocityLaw` and `Exponent`: the velocity of each Note On by a power, a factor, an offset or a fixed value.
- `NoteLedger`, `NoteMap` and `Counts`: the output note of every sounding input note, for an effect that moves notes.
- `Scheduler` and `SchedulerFull`: a queue of a fixed capacity of events to come, by frame.
- `Arpeggiator` (`ArpSettings`, `Pattern`) and `NoteRepeat` (`RepeatSettings`): the keys that are down played at the steps of a `StepClock`, free or on a transport's grid (`StepTiming`).
- `MidiDelay` (`DelaySettings`, `DelayTiming`): each note again at an interval in time or beats, weaker each time.
