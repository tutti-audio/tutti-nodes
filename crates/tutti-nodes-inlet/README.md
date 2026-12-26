# tutti-nodes-inlet

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Bring sound and notes into an audio graph from the rest of your program.

- Play samples that a decoder or another thread produces.
- Play a microphone or a network stream whose clock drifts, without gaps or clicks.
- Send in MIDI events, each at its exact moment.
- Writing never waits, and the audio thread never does either.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as these, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-inlet = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-buffers = { git = "https://github.com/tutti-audio/tutti-buffers", rev = "c7a169b9d93cc75959d4bd389025eefb3ce7f18a" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

Samples written by a producer come out of the graph:

```rust
use tutti_buffers::Interleaved;
use tutti_graph::{ChannelMap, Graph, NodeKey, Port, SampleRate, Samples, Wire};
use tutti_nodes_inlet::Inlet;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().sample_rate(SampleRate::HZ_48000).build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // The inlet goes into the graph, and you keep its writer. The queue holds 4096 samples.
    let (inlet, mut writer) =
        Inlet::<f32>::new(ChannelMap::MONO, Samples::new(4096), SampleRate::HZ_48000);
    let inlet_key = NodeKey::new(1);
    let [inlet_out] = graph.add(inlet_key, inlet)?.audio_outputs().indices()?;
    let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
    graph.connect(Wire::audio(Port::new(inlet_key, inlet_out), speaker))?;
    graph.commit()?;

    // The producer's side: write some sound. This never waits.
    writer.push(Interleaved::mono(&[0.25, 0.5, -0.5]))?;

    // The audio thread: play four samples. The queue has three, so the last one is silence.
    let mut played = Vec::new();
    renderer.render(Samples::new(4), |_, _, planes| played.extend_from_slice(planes.plane(0)));
    assert_eq!(played, [0.25, 0.5, -0.5, 0.0]);
    assert_eq!(writer.losses().lost, 1);
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-inlet/src/lib.rs) says when the producer needs `FollowingInlet`, which follows a clock that drifts, instead. Build it with `cargo doc --open -p tutti-nodes-inlet`.

The optional `serde` feature saves and loads the loop bandwidth. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
