# tutti-voice-allocation

[![crates.io](https://img.shields.io/crates/v/tutti-voice-allocation.svg)](https://crates.io/crates/tutti-voice-allocation)
[![docs.rs](https://docs.rs/tutti-voice-allocation/badge.svg)](https://docs.rs/tutti-voice-allocation)
[![license](https://img.shields.io/crates/l/tutti-voice-allocation.svg)](#license)

The note logic of an instrument: what a synthesizer or a sampler does with each MIDI message before it makes sound. A `VoiceAllocator` reads a channel voice message and answers with commands: start a voice (stealing one when all are busy), release it, cut it, or move its pitch. It reads the pedals, the channel controllers and registered parameters, the MIDI 2.0 per-note controllers, the MIDI Tuning Standard and the Universal System Exclusive messages an instrument hears, and follows General MIDI 2 on Rhythm Channels and System On and Off, through `tutti_general_midi::mpe::Receiver`. In an MPE zone each note is told its own pitch, pressure and third dimension; a silence after Active Sensing releases every voice, by the times the caller passes. A patch is told each note's program, bank and channel role, and the General MIDI 2 readings an instrument applies itself (the reverb and chorus parameters, Controller Destination Setting, Key-Based Instrument Control) are read from the allocator. The other direction, what an MPE output sends, is `tutti_mpe::sender::Sender`.

It makes no sound, has no audio and starts no thread, and after construction it allocates nothing. It is `no_std` with `alloc`. It builds for `thumbv7em-none-eabihf`, a target with no 64-bit atomics and no std.

```rust
use tutti_midi1::{MidiChannel, channel_voice::NoteNumber};
use tutti_ump::midi2::{Attribute, ChannelVoice, Velocity};
use tutti_voice_allocation::{Patch, Strike, VoiceAllocator, VoiceCommand, VoiceConfig, VoiceSpec};

/// An instrument that sounds one voice for each note.
struct OneVoice;

impl Patch for OneVoice {
    fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
        spec(VoiceSpec { group: None, scope: 0, tag: 0 });
    }
}

let mut allocator = VoiceAllocator::new(VoiceConfig::default());
let note_on = ChannelVoice::NoteOn {
    note: NoteNumber::new(60).unwrap(),
    velocity: Velocity::CENTER,
    attribute: Attribute::NoAttributeData,
};
// The closure answers the envelope level of a sounding voice; there is none yet.
let commands = allocator.receive(MidiChannel::MIN, note_on, &OneVoice, |_| None);
assert!(matches!(commands, [VoiceCommand::Start { .. }]));
```

It is no node and takes nothing of the tutti graph. Part of [tutti-nodes](https://github.com/tutti-audio/tutti-nodes).

The `serde` feature, which enables no `std`, adds `Serialize` and `Deserialize` to `VoiceConfig` and the rules it names:
`Mode`, `Retrigger`, `Order` and `Steal`.

## License

Licensed under either of Apache License, Version 2.0 or MIT license at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
