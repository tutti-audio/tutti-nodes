# tutti-midi-effects

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

MIDI effects without an audio graph: give them packets, read the packets that come out.

- Transpose, move channels, filter and shape how hard keys feel.
- Arpeggiate, repeat and echo notes, at your own speed or in time with a song.
- Play clips, and send clock and time code.
- No allocation once made, `no_std`, no threads.

For the same effects as nodes of a graph, see [`tutti-nodes-midi`](https://github.com/tutti-audio/tutti-nodes/tree/main/crates/tutti-nodes-midi).

## Example

```toml
[dependencies]
tutti-midi-effects = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-ump = { git = "https://github.com/tutti-audio/tutti-midi-spec", rev = "d361eac8f261bba60dfaf7f31cbbe60b7934d824" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A transposer moves a Note On up seven semitones:

```rust
use tutti_midi_effects::{Transpose, Transposition};
use tutti_ump::Ump;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut transpose = Transpose::new(64, Transposition(7));
    let mut out = Vec::new();
    // A MIDI 1.0 Note On of note 60 (hex 3C) on the first channel.
    transpose.receive(Ump::masked([0x2090_3C64, 0, 0, 0]), |packet| {
        out.push(packet);
        true
    });
    assert_eq!(out, [Ump::masked([0x2090_4364, 0, 0, 0])]); // note 67
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-midi-effects/src/lib.rs) says which effect to use for what. Build it with `cargo doc --open -p tutti-midi-effects`.

The `serde` feature saves the settings of the effects. The crate is `no_std` with `alloc`, and needs Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
