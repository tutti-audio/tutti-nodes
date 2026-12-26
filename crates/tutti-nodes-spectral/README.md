# tutti-nodes-spectral

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Nodes for an audio graph that change a sound frequency by frequency.

- Shift the pitch up or down by up to two octaves, at the same speed.
- Remove hiss and other steady noise.
- Split sustained tones from drum hits.
- Make one sound talk with the shape of another (a vocoder).

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as these, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-spectral = { git = "https://github.com/tutti-audio/tutti-nodes", features = ["fft"] }
tutti-nodes-oscillator = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A 440 Hz tone comes out an octave higher:

```rust
use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
use tutti_nodes_spectral::{HopSize, PitchShifter, WindowLength};
use tutti_units::{Amplitude, Hz, Mix, Semitones};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // Pieces of 2048 samples, one every 512. Shift 12 semitones up, and hear only the result.
    let window = WindowLength::new(Samples::new(2_048)).ok_or("window")?;
    let hop = HopSize::new(Samples::new(512)).ok_or("hop")?;
    let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
    let (shifter, _knobs) =
        PitchShifter::new(ChannelMap::MONO, window, hop, Semitones::new(12.0), Mix::WET)?;

    let (tone_key, shifter_key) = (NodeKey::new(1), NodeKey::new(2));
    let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
    let ports = graph.add(shifter_key, shifter)?;
    let [signal, _semitones, _mix] = ports.audio_inputs().indices()?;
    let [out] = ports.audio_outputs().indices()?;
    let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
    graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(shifter_key, signal)))?;
    graph.connect(Wire::audio(Port::new(shifter_key, out), speaker))?;
    graph.commit()?;

    // On the audio thread: play one second.
    let mut heard = Vec::new();
    renderer.render(Samples::new(48_000), |_, _, planes| {
        heard.extend_from_slice(planes.plane(0));
    });

    // Count the upward zero crossings of the second half: 880 Hz is 440 of them.
    let crossings = heard[24_000..].windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
    assert!((crossings as i32 - 440).abs() <= 3, "{crossings}");
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-spectral/src/lib.rs) says which node to use for what. Build it with `cargo doc --open -p tutti-nodes-spectral --features fft`.

The nodes are behind the feature `fft`, and the optional `serde` feature saves and loads their settings. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
