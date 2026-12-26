# tutti-nodes-resonator

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Resonator nodes for an audio graph: make a sound ring like a struck bar, or sing a vowel.

- Bars, plates and drum heads from a list of ringing tones.
- The vowels of bass to soprano voices, gliding from one to another.
- Tune them from any thread, or let another signal move them.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as these, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-resonator = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-oscillator = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A saw wave sings "ah":

```rust
use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
use tutti_nodes_resonator::{FormantFilter, Voice, Vowel};
use tutti_units::{Amplitude, Hz};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    let (buzz, _) = Oscillator::<f32>::new(OscillatorWave::Saw, Hz::new(110.0), Amplitude::UNITY);
    let (mouth, _knobs) = FormantFilter::<f32>::new(ChannelMap::MONO, Voice::Bass, Vowel::A);

    // Add the two nodes and a speaker, and wire them in a row.
    let (buzz_key, mouth_key) = (NodeKey::new(1), NodeKey::new(2));
    let [buzz_out] = graph.add(buzz_key, buzz)?.audio_outputs().indices()?;
    let ports = graph.add(mouth_key, mouth)?;
    let [source, _mix] = ports.audio_inputs().indices()?;
    let [mouth_out] = ports.audio_outputs().indices()?;
    let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
    graph.connect(Wire::audio(Port::new(buzz_key, buzz_out), Port::new(mouth_key, source)))?;
    graph.connect(Wire::audio(Port::new(mouth_key, mouth_out), speaker))?;
    graph.commit()?;

    // On the audio thread: compute one second.
    let mut peak = 0.0f32;
    renderer.render(Samples::new(48_000), |_, _, planes| {
        peak = planes.plane(0).iter().fold(peak, |p, x| p.max(x.abs()));
    });
    assert!(peak > 0.0);
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-resonator/src/lib.rs) glides between vowels and says which node to use for what. Build it with `cargo doc --open -p tutti-nodes-resonator`.

The optional `serde` feature saves and loads settings. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
