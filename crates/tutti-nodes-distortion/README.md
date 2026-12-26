# tutti-nodes-distortion

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Distortion nodes for an audio graph: add warmth, grit or a lo-fi crunch to a sound.

- Soft and hard clipping, a pedal's diodes, a valve stage, and tape-like magnetic memory.
- A bit crusher, and a quantizer that dithers down to 16 or 24 bits.
- Change drive and tone from any thread, or let another signal move them.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as these, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-distortion = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-oscillator = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
tutti-dsp-nonlinear = { git = "https://github.com/tutti-audio/tutti-dsp", rev = "619fb36814a7db73c835db5a59451022f4d164bc" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A tone through a soft distortion:

```rust
use tutti_dsp_nonlinear::{Curve, Waveshape};
use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
use tutti_nodes_distortion::Waveshaper;
use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
use tutti_units::{Amplitude, Drive, Hz};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
    let soft = Waveshape::new(Curve::Tanh);
    let (shaper, knobs) = Waveshaper::<f32>::new(ChannelMap::MONO, soft, None);
    knobs.drive.store(Drive::new(3.0));

    // Add the two nodes and a speaker, and wire them in a row.
    let (tone_key, shaper_key) = (NodeKey::new(1), NodeKey::new(2));
    let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
    let ports = graph.add(shaper_key, shaper)?;
    let [signal, _drive] = ports.audio_inputs().indices()?;
    let [shaper_out] = ports.audio_outputs().indices()?;
    let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
    graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(shaper_key, signal)))?;
    graph.connect(Wire::audio(Port::new(shaper_key, shaper_out), speaker))?;
    graph.commit()?;

    // On the audio thread: compute 10 ms.
    let mut peak = 0.0f32;
    renderer.render(Samples::new(480), |_, _, planes| {
        peak = planes.plane(0).iter().fold(peak, |p, x| p.max(x.abs()));
    });
    assert!((peak - 0.995).abs() < 0.01); // tanh(3)
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-distortion/src/lib.rs) says which node to use for what. Build it with `cargo doc --open -p tutti-nodes-distortion`.

The optional `serde` feature saves and loads settings. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
