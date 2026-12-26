# tutti-nodes-convolution

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Convolution for an audio graph: play any sound through a recorded room, guitar cabinet or filter.

- Give it the recording of a click in a space, and it puts your sound there.
- Every channel on its own, or every input reaching every output.
- Replace the recording while it plays, with a crossfade.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as these, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-convolution = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-oscillator = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
tutti-buffers = { git = "https://github.com/tutti-audio/tutti-buffers", rev = "c7a169b9d93cc75959d4bd389025eefb3ce7f18a" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A tone goes through a tiny response that halves it, which is then replaced:

```rust
use tutti_buffers::{ChannelMap, Planes};
use tutti_graph::{Graph, NodeKey, Port, Samples, Wire};
use tutti_nodes_convolution::{Convolver, ImpulseResponse, Partitioning, Swap};
use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
use tutti_units::{Amplitude, Hz, SampleRate};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // A response is built before it reaches the audio thread.
    let response = |taps: &[f32]| {
        ImpulseResponse::new(&Planes::mono(taps), SampleRate::HZ_48000, Partitioning::default())
    };

    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // The node goes into the graph, and you keep the handle.
    let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
    let (convolver, mut handle) =
        Convolver::<f32>::new(ChannelMap::MONO, response(&[0.5])?, Swap::default())?;

    let (tone_key, conv_key) = (NodeKey::new(1), NodeKey::new(2));
    let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
    let ports = graph.add(conv_key, convolver)?;
    let [signal] = ports.audio_inputs().indices()?;
    let [conv_out] = ports.audio_outputs().indices()?;
    let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
    graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(conv_key, signal)))?;
    graph.connect(Wire::audio(Port::new(conv_key, conv_out), speaker))?;
    graph.commit()?;

    // On the audio thread.
    let mut loudest = |frames| {
        let mut peak = 0.0f32;
        renderer.render(Samples::new(frames), |_, _, planes| {
            peak = planes.plane(0).iter().fold(peak, |p, x| p.max(x.abs()));
        });
        peak
    };
    assert!((loudest(480) - 0.5).abs() < 0.01);

    // From any thread: a new response. The node crossfades to it over 50 ms, 2400 frames.
    let set = handle.set(response(&[0.25])?)?;
    loudest(2_880);
    assert!((loudest(480) - 0.25).abs() < 0.01);
    assert!(handle.applied().has_reached(set));
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-convolution/src/lib.rs) shows both kinds of convolver. Build it with `cargo doc --open -p tutti-nodes-convolution`.

The optional `serde` feature saves and loads settings. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
