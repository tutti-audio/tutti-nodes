# tutti-nodes-modulator

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Effects that change a sound with a moving wave: pulse its volume, move it from side to side, or shift its pitch in strange ways.

- Tremolo and auto-pan, at their own rate or in time with a song.
- A ring modulator and a frequency shifter.

These are effects. Slow waves and envelopes that move other controls are in [`tutti-nodes-modulation`](https://github.com/tutti-audio/tutti-nodes/tree/main/crates/tutti-nodes-modulation).

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as these, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-modulator = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-oscillator = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A tone pulses twice a second:

```rust
use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
use tutti_nodes_modulator::{LfoWave, Tremolo};
use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
use tutti_units::{Amplitude, Bipolar, Hz};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
    // A sine wave at 2 Hz, with a depth of 1.
    let (tremolo, _controls) =
        Tremolo::<f32>::new(ChannelMap::MONO, LfoWave::Sine, Hz::new(2.0), Bipolar::MAX);

    let (tone_key, tremolo_key) = (NodeKey::new(1), NodeKey::new(2));
    let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
    let ports = graph.add(tremolo_key, tremolo)?;
    let [signal, _rate, _depth] = ports.audio_inputs().indices()?;
    let [out] = ports.audio_outputs().indices()?;
    let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;

    graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(tremolo_key, signal)))?;
    graph.connect(Wire::audio(Port::new(tremolo_key, out), speaker))?;
    graph.commit()?;

    // On the audio thread: play half a second, in blocks of 10 ms.
    let mut peaks = Vec::new();
    for _ in 0..50 {
        renderer.render(Samples::new(480), |_, _, planes| {
            peaks.push(planes.plane(0).iter().fold(0.0f32, |p, x| p.max(x.abs())));
        });
    }
    assert!(peaks[12] > 0.99); // a quarter of the way: the crest of the wave
    assert!(peaks[37] < 0.01); // three quarters: the trough, silent
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-modulator/src/lib.rs) says which effect to use for what and how to move its knobs. Build it with `cargo doc --open -p tutti-nodes-modulator`.

The optional `serde` feature saves and loads the LFO wave. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
