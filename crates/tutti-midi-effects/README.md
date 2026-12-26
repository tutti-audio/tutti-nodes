# tutti-midi-effects

[![crates.io](https://img.shields.io/crates/v/tutti-midi-effects.svg)](https://crates.io/crates/tutti-midi-effects)
[![docs.rs](https://docs.rs/tutti-midi-effects/badge.svg)](https://docs.rs/tutti-midi-effects)
[![license](https://img.shields.io/crates/l/tutti-midi-effects.svg)](#license)

MIDI effects: Universal MIDI Packets in, packets out, with the MIDI 1.0 and MIDI 2.0 channel voice messages each kept in their own protocol. `Transpose` moves notes by semitones, `ChannelMap` moves Groups and channels, `MidiFilter` keeps messages by Group, channel, kind and key range, and `VelocityLaw` moves the velocity of each Note On. Under them is the `NoteLedger`, which remembers the output note of every sounding input note: a Note Off ends what its Note On started, although a setting changed in between, and the per-note messages (Polyphonic Pressure, Per-Note Pitch Bend, the per-note controllers and management, Portamento Control) follow their note.

A `Scheduler` keeps events to come by frame, in a fixed capacity, for the effects that send them later.

Three effects play in time. `Arpeggiator` plays the keys that are down one by one and `NoteRepeat` strikes them all again, at the steps of a `StepClock`: a rate in hertz, or the grid lines of a [`tutti-timeline`](https://github.com/tutti-audio/tutti-timeline) `Transport`, where step `k` is on grid line `k`. `MidiDelay` sends each note again at an interval in seconds or beats. Each note one of them makes has exactly one Note Off, through a seek, a loop wrap and a stop. They are given a span of frames at a time and the transport in force for it.

`ClockOut` sends such a transport as MIDI Beat Clock, Start, Stop, Continue and Song Position Pointer, and `MtcOut` as MIDI Time Code. `ClipPlayer` plays a `ClipTimeline`, made from a `tutti-midi-file` timeline, under one: a seek or a loop wrap ends the sounding notes and chases the settings of the new position, of every Group, with the General MIDI 2 receiver, and a stop ends all notes.

An effect reads one packet at a time and gives its output to a closure, which answers whether it took the packet, so a refusal is known at once: a refused Note Off is kept and sent later, and everything refused or dropped is counted. After construction nothing allocates. It is `no_std` with `alloc`, makes no sound and starts no thread. It builds for `thumbv7em-none-eabihf`, a target with no 64-bit atomics and no std.

```rust
use tutti_midi_effects::{Transpose, Transposition};
use tutti_ump::Ump;

let mut transpose = Transpose::new(64, Transposition(7));
let mut out = Vec::new();
// A MIDI 1.0 Note On of note 60.
transpose.receive(Ump::masked([0x2090_3C64, 0, 0, 0]), |packet| {
    out.push(packet);
    true
});
assert_eq!(out, [Ump::masked([0x2090_4364, 0, 0, 0])]);
```

The `serde` feature, which enables no `std`, adds `Serialize` and `Deserialize` to the settings an app saves: `ArpSettings` and its `Pattern`, `DelaySettings`, `RepeatSettings`, `Routes`, `Pass` and its `Kind`, `Transposition`, and `VelocityLaw` with its `Exponent`.

It is no node and takes nothing of the tutti graph. Part of [tutti-nodes](https://github.com/tutti-audio/tutti-nodes).

## License

Licensed under either of Apache License, Version 2.0 or MIT license at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
