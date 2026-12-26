# tutti-nodes-cv

MIDI to control signals for the tutti graph: the adapters between an event input and nodes driven by signals.

| Node | Event input | Outputs (mono, audio rate) |
|---|---|---|
| `NoteToCv` | notes, with their bend, tuning and glide | gate, trigger, pitch in octaves, velocity |
| `PolyToCv` | notes, with their bend, tuning, glide and Polyphonic Pressure | gate, pitch in octaves, velocity, pressure, for each of its voices |
| `ControllersToCv` | controllers, bend, pressure, per-note expression | one for each `Signal` it is made with |

`NoteToCv` is `tutti-voice-allocation`'s `VoiceAllocator` with one voice, so note priority, legato, the pedals, bend, per-note
pitch and portamento are the allocator's and its receivers' rules. It is made mono or legato, with a reference note for pitch 0, and reads one
Group, and every channel of it or one. A MIDI 1.0 packet is translated by the allocator's receiver, RPNs included.

```rust
use tutti_nodes_cv::NoteToCv;
use tutti_ump::midi1::channel_voice::NoteNumber;

// Pitch 0 is A4: set an oscillator's frequency cell to 440 Hz and wire the pitch to its frequency input.
let notes = NoteToCv::mono(NoteNumber::new(69).unwrap());
```

`PolyToCv` is the same allocator with up to 16 voices, each with its own four outputs. A new note on a voice whose
gate is up drops the gate for one frame.

```rust
use core::num::NonZeroUsize;
use tutti_nodes_cv::PolyToCv;
use tutti_ump::midi1::channel_voice::NoteNumber;

let four = NonZeroUsize::new(4).unwrap();
let notes = PolyToCv::new(four, NoteNumber::new(69).unwrap())?;
# Ok::<(), tutti_nodes_cv::TooManyVoices>(())
```

`ControllersToCv` is made with the signals to play: a controller number, the pitch bend in octaves, Channel Pressure,
and of the note playing its Polyphonic Pressure or a per-note controller. Outputs step at their messages' frames and are
not smoothed.

```rust
use tutti_nodes_cv::{ControllersToCv, Signal};
use tutti_ump::midi1::control_change::ControllerNumber;

let brightness = ControllerNumber::new(74).unwrap();
let signals = ControllersToCv::new([Signal::Controller(brightness), Signal::NotePressure])?;
# Ok::<(), tutti_nodes_cv::SignalError>(())
```

The nodes also read the system messages of their Group: Universal System Exclusive (Master Fine and Coarse Tuning,
the MIDI Tuning Standard, the General MIDI System messages), Active Sensing, with its time counted in output frames, and
System Reset.

The crate adapts to the node interface and holds no note logic of its own.

The `serde` feature adds `Serialize` and `Deserialize` to the settings an app saves: `Signal`.
