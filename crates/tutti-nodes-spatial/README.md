# tutti-nodes-spatial

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Placing sound in an audio graph: left or right, near or far, or all around the listener.

- Pan a mono sound, widen a stereo pair, or make a source sound far away.
- Surround speakers, headphones and ambisonics.
- Convert between sets of channels, such as 5.1 into stereo.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as these, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-spatial = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-oscillator = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
tutti-buffers = { git = "https://github.com/tutti-audio/tutti-buffers", rev = "c7a169b9d93cc75959d4bd389025eefb3ce7f18a" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A mono tone is placed to the left in stereo, then moved to the middle:

```rust
use tutti_buffers::ChannelMap;
use tutti_graph::{Graph, NodeKey, Port, Samples, Wire};
use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
use tutti_nodes_spatial::{PanLaw, Panner};
use tutti_units::{Amplitude, Hz, Pan};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // A node comes with its knobs. The node goes into the graph, and you keep the knobs.
    let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
    let (panner, knobs) = Panner::new(PanLaw::Sine, Pan::LEFT);

    // Add the two nodes and a stereo speaker pair, each under a key you choose.
    let (tone_key, pan_key) = (NodeKey::new(1), NodeKey::new(2));
    let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
    let ports = graph.add(pan_key, panner)?;
    let [source, _control] = ports.audio_inputs().indices()?;
    let [pair] = ports.audio_outputs().indices()?; // one port of two channels
    let speakers = graph.add_output(NodeKey::new(3), ChannelMap::STEREO)?;

    // Wire them: tone to panner, panner to speakers.
    graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(pan_key, source)))?;
    graph.connect(Wire::audio(Port::new(pan_key, pair), speakers))?;
    graph.commit()?;

    // On the audio thread: the loudest sample of each speaker over 10 ms.
    let mut loudest = || {
        let mut peak = [0.0f32; 2];
        renderer.render(Samples::new(480), |_, _, planes| {
            for (side, peak) in peak.iter_mut().enumerate() {
                *peak = planes.plane(side).iter().fold(*peak, |p, x| p.max(x.abs()));
            }
        });
        peak
    };
    let [left, right] = loudest();
    assert!(left > 0.99 && right == 0.0);

    // From any thread: move it to the middle.
    knobs.pan.store(Pan::default());
    loudest(); // the sound glides over at the start of this one
    let [left, right] = loudest();
    assert!((left - 0.707).abs() < 0.01); // both 3 dB down
    assert!((right - 0.707).abs() < 0.01);
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-spatial/src/lib.rs) says which node to use for what. Build it with `cargo doc --open -p tutti-nodes-spatial`.

The optional `fft` feature adds the headphone renderer, and `serde` saves and loads settings. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
