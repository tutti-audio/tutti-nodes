# tutti-nodes-meter

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Meters for an audio graph: see how loud a signal is, and how wide its stereo image is.

- Peak and RMS levels of every channel.
- Loudness in LUFS, the unit of broadcast and streaming delivery, and true peaks.
- Stereo correlation, balance, mid and side.
- Read them from any thread, without disturbing the audio.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as these, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-meter = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-oscillator = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A 440 Hz tone goes to a speaker, with a peak meter beside it:

```rust
use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
use tutti_nodes_meter::{Level, LevelMeter};
use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
use tutti_units::{Amplitude, Hz};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // Add two nodes and a speaker, each under a key you choose.
    let half = Amplitude::new(0.5).unwrap();
    let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), half);
    let (meter, controls) = LevelMeter::new(ChannelMap::MONO, Level::Peak);
    let (tone_key, meter_key) = (NodeKey::new(1), NodeKey::new(2));
    let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
    let [signal, _time] = graph.add(meter_key, meter)?.audio_inputs().indices()?;
    let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;

    // The tone feeds both the speaker and the meter.
    let tone_out = Port::new(tone_key, tone_out);
    graph.connect(Wire::audio(tone_out, speaker))?;
    graph.connect(Wire::audio(tone_out, Port::new(meter_key, signal)))?;
    graph.commit()?;

    // On the audio thread: compute 480 samples, 10 ms.
    renderer.render(Samples::new(480), |_, _, _| {});

    // On any thread: half of full scale is -6.02 dB.
    let level = controls.readings.channel(0).and_then(|r| r.value()).unwrap();
    assert!((level.get() + 6.02).abs() < 0.01);
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-meter/src/lib.rs) says which meter to use for what. Build it with `cargo doc --open -p tutti-nodes-meter`.

The optional `serde` feature saves and loads the kind of level meter. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
