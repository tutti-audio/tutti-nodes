# tutti-voicing

[![crates.io](https://img.shields.io/crates/v/tutti-voicing.svg)](https://crates.io/crates/tutti-voicing)
[![docs.rs](https://docs.rs/tutti-voicing/badge.svg)](https://docs.rs/tutti-voicing)
[![license](https://img.shields.io/crates/l/tutti-voicing.svg)](#license)

The note logic of an instrument: what a synthesizer or a sampler does with each MIDI message before it makes sound. A `VoiceAllocator` reads a channel voice message and answers with commands: start a voice (stealing one when all are busy), release it, cut it, or move its pitch. It reads the pedals, the channel controllers and registered parameters, the MIDI 2.0 per-note controllers, the MIDI Tuning Standard and the Universal System Exclusive messages an instrument hears, and follows General MIDI 2 on Rhythm Channels and System On and Off, through `tutti_general_midi::mpe::Receiver`. In an MPE zone each note is told its own pitch, pressure and third dimension; a silence after Active Sensing releases every voice, by the times the caller passes. The other direction, what an MPE output sends, is `tutti_mpe::sender::Sender`; `mpe::IdleLongest` is the choice of the Member Channel each note takes.

It makes no sound, has no audio and starts no thread, and after construction it allocates nothing. It is `no_std` with `alloc`.

Part of [tutti-midi](https://github.com/tutti-audio/tutti-midi): MIDI 2.0 crates for Rust.

## License

Licensed under either of Apache License, Version 2.0 or MIT license at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
