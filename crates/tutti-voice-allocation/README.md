# tutti-voice-allocation

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

The part of a synthesizer that decides, for each key you press, which of its sounds to start, stop or bend.

- Plays many notes at once, or one note that slurs from key to key.
- Chooses which sound to give up when it runs out.
- Follows the pedals, pitch wheel, tunings and MPE controllers.

It makes no sound itself: your instrument does that.

## Example

```toml
[dependencies]
tutti-voice-allocation = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-ump = { git = "https://github.com/tutti-audio/tutti-midi-spec", rev = "d361eac8f261bba60dfaf7f31cbbe60b7934d824" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A note is pressed, and the allocator says which *voice* (one sound) to start:

```rust
use tutti_ump::midi1::{MidiChannel, channel_voice::NoteNumber};
use tutti_ump::midi2::{ChannelVoice, Velocity};
use tutti_voice_allocation::{Patch, Strike, VoiceAllocator, VoiceCommand, VoiceConfig, VoiceSpec};

/// An instrument that sounds one voice for each note.
struct OneVoice;

impl Patch for OneVoice {
    fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
        spec(VoiceSpec { group: None, scope: 0, tag: 0 });
    }
}

fn main() {
    let mut allocator = VoiceAllocator::new(VoiceConfig::default());

    // Note number 60 is middle C.
    let middle_c = NoteNumber::new(60).unwrap();
    let note_on = ChannelVoice::note_on(middle_c, Velocity::CENTER);

    // The closure says how loud each sounding voice is. There is none yet.
    let commands = allocator.receive(MidiChannel::MIN, note_on, &OneVoice, |_| None);
    assert!(matches!(commands, [VoiceCommand::Start { .. }]));
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-voice-allocation/src/lib.rs) starts from packets and says which type does what. Build it with `cargo doc --open -p tutti-voice-allocation`.

The optional `serde` feature saves and loads the settings. The crate is `no_std` (it needs `alloc`) and needs Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
