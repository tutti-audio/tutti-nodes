# tutti-nodes-modulation

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Slow waves, envelopes and followers that move another node's controls while a sound plays.

- A repeating wave (an *LFO*), at its own rate or in time with a song.
- The envelope of a note, and a follower of how loud a signal is.
- Automation: play a curve drawn over a song, or record one.

These make control signals. Effects that change a sound with a built-in wave, such as a tremolo, are in [`tutti-nodes-modulator`](https://github.com/tutti-audio/tutti-nodes/tree/main/crates/tutti-nodes-modulator).

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as these, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-modulation = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-gain = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-oscillator = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A slow wave turns the volume of a tone up and down, twice a second:

```rust


fn main() -> Result<(), Box<dyn std::error::Error>> {

    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-modulation/src/lib.rs) explains the wiring and says which source to use for what. Build it with `cargo doc --open -p tutti-nodes-modulation`.

The optional `serde` feature saves and loads the settings, such as the wave of an LFO. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
