# tutti-nodes-midi

MIDI to MIDI for the tutti graph: nodes with one event input and one event output, and nodes that send what a transport says.

| Node | What it does | Output rate |
|---|---|---|
| `Transpose` | moves notes by semitones | the input's, and one for each note it keeps |
| `ChannelMap` | moves Groups and channels | the input's, and one for each note it keeps |
| `MidiFilter` | keeps messages by Group, channel, kind and key range | the input's, and one for each note it keeps |
| `VelocityCurve` | moves Note On velocities by a power, a factor, an offset or a fixed value | the input's |
| `Arpeggiator` | plays the keys that are down one at a time, free or on the beat | two for each step a block can hold, and the input's |
| `NoteRepeat` | strikes the keys that are down again, free or on the beat | two for each step and key, and the input's |
| `MidiDelay` | echoes notes in seconds or beats | the queue's, and 17 times the input's |
| `ToMidi2` | MIDI 1.0 to MIDI 2.0, the Default Translation over a stream (M2-104 D.3) | the input's, and 256 |
| `ToMidi1` | MIDI 2.0 to MIDI 1.0, the Default Translation (M2-104 D.2) | four times the input's |
| `ClockOut` | no input: the transport as Beat Clock, Start, Stop, Continue and Song Position Pointer (MIDI 1.0) | one for each 64 frames, and 8 |
| `MtcOut` | no input: the transport as MIDI Time Code, Quarter Frames, Full Message and NAK | one for each 64 frames, and 8 |
| `ClipPlayer` | no input: a clip of events placed in beats, with loop, seek, stop and controller chase | 1 024, or as made |

All but the translations keep each packet in its protocol; translation is a node of its own. Settings are cells the app writes
(a `Param`, or a `Publisher` for one that is no number), read at the start of each call; no node has a control input.

A node that sends notes asks the graph for a final call: a removed wire out of it gets a Note Off for each note sounding,
in the protocol of its Note On, and the wires it keeps get nothing, and a removed node gives the same for each note it has
sounding. `VelocityCurve`, `ToMidi1` and `ToMidi2` record what they pass on for this (`tutti_midi_effects::SentNotes`), at
most `NOTES` notes unless made `with_capacity`; a Note On past that is not sent, and counted. After the Note Offs each of these nodes lifts the damper, Sostenuto and Hold 2 pedals it sent and left down. A `ClockOut` whose receivers
are told to play gives a Stop the same way, and an `MtcOut` whose receivers were told that time runs gives the NAK.

```rust
use tutti_nodes_midi::{ToMidi2, Transpose};
use tutti_units::{Seconds, Semitones};

// An octave up, then to MIDI 2.0: wire one node's event output to the next one's input.
let (up, controls) = Transpose::new(Semitones::new(12.0));
let (to_midi2, to_midi2_readings) = ToMidi2::new(Seconds::new(0.1));
```

The nodes that play in time are made `free` or `synced`. A synced one takes the `Publisher` of the `tutti_timeline::Transport`
the app's transport publishes, and reads it at its output frame. `ClockOut`, `MtcOut` and `ClipPlayer` take one too.

The algorithms of all but the translations are `tutti-midi-effects`, and the translation is `tutti-ump`'s: the crate adapts them
to the node interface and holds no note logic of its own.
