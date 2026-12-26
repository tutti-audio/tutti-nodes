# tutti-nodes-synthesis

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Synthesizer voices for an audio graph: FM, additive, vowel-like and granular sound.

- Bells and electric pianos (FM), organ tones (additive), singing vowels, and clouds of grains from a recording.
- Change pitch and colour from any thread, or let another signal move them.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as these, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-synthesis = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A bright FM tone:

```rust
use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
use tutti_nodes_synthesis::{Algorithm, Fm, FmPatch, OperatorCount};
use tutti_units::{Hz, ModulationIndex};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // Two sine waves: the first bends the second.
    let patch = FmPatch::new(Algorithm::chain(OperatorCount::new(2).unwrap()));
    let (voice, knobs) = Fm::<f32>::new(patch, Hz::new(440.0));
    knobs.index.store(ModulationIndex::clamped(2.0)); // how strongly: more is brighter

    // Add the voice and a speaker, and wire them.
    let voice_key = NodeKey::new(1);
    let [voice_out] = graph.add(voice_key, voice)?.audio_outputs().indices()?;
    let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
    graph.connect(Wire::audio(Port::new(voice_key, voice_out), speaker))?;
    graph.commit()?;

    // On the audio thread: compute 100 ms.
    let mut peak = 0.0f32;
    renderer.render(Samples::new(4_800), |_, _, planes| {
        peak = planes.plane(0).iter().fold(peak, |p, x| p.max(x.abs()));
    });
    assert!(peak > 0.9 && peak < 1.1);
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-synthesis/src/lib.rs) says which node to use for what. Build it with `cargo doc --open -p tutti-nodes-synthesis`.

The optional `serde` feature saves and loads settings. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
