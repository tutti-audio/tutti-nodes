# tutti-nodes-tap

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Record what an audio graph plays, or read the notes it sends, from outside the audio thread.

- Record any signal in the graph, at any number of channels.
- Take MIDI events out of the graph, to send or to save.
- Every sample and event is stamped with the moment it is played.
- A reader that falls behind loses data, and can tell how much. The audio never waits.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as these, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-tap = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-oscillator = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-buffers = { git = "https://github.com/tutti-audio/tutti-buffers", rev = "c7a169b9d93cc75959d4bd389025eefb3ce7f18a" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

Record a tenth of a second of a 440 Hz tone into memory:

```rust
use tutti_buffers::PlanesBuf;
use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
use tutti_nodes_tap::{AudioTap, Pull};
use tutti_units::{Amplitude, Hz};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // The tap goes into the graph, and you keep its reader. Its queue holds one second.
    let half = Amplitude::new(0.5).unwrap();
    let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), half);
    let (tap, mut reader) = AudioTap::new(ChannelMap::MONO, Samples::new(48_000));

    let (tone_key, tap_key) = (NodeKey::new(1), NodeKey::new(2));
    let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
    let [tap_in] = graph.add(tap_key, tap)?.audio_inputs().indices()?;
    let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;

    // Whatever feeds the speaker also feeds the tap.
    let tone_out = Port::new(tone_key, tone_out);
    graph.connect(Wire::audio(tone_out, speaker))?;
    graph.connect(Wire::audio(tone_out, Port::new(tap_key, tap_in)))?;
    graph.commit()?;

    let mut played = Vec::new();
    let mut recording = Vec::new();
    let mut buffer = PlanesBuf::<f32>::zero(reader.channels(), Samples::new(480));
    for _ in 0..10 {
        // On the audio thread: compute 10 ms.
        renderer.render(Samples::new(480), |_, _, planes| {
            played.extend_from_slice(planes.plane(0));
        });
        // On your thread: empty the queue.
        while let Pull::Ready(span) = reader.pull(buffer.as_planes_mut()) {
            recording.extend_from_slice(&buffer.as_planes().plane(0)[..span.frames.get()]);
        }
    }

    // A tenth of a second, sample for sample what the speaker got.
    assert_eq!(recording.len(), 4_800);
    assert_eq!(recording, played);
    assert_eq!(reader.losses().lost, 0);
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-tap/src/lib.rs) says which tap to use and how to read it. Build it with `cargo doc --open -p tutti-nodes-tap`.

The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
