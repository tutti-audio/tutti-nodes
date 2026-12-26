# tutti-nodes-modulation

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Slow waves, envelopes and followers that move another node's controls while a sound plays.

- A repeating wave (an *LFO*), at its own rate or in time with a song.
- The envelope of a note, and a follower of how loud a signal is.
- Automation: play a curve drawn over a song, or record one.

These make control signals. Effects that change a sound with a built-in wave, such as a tremolo, are in [`tutti-nodes-modulator`](https://github.com/tutti-audio/tutti-nodes/tree/main/crates/tutti-nodes-modulator).

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as these, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-modulation = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-gain = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-oscillator = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
```

The `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A slow wave turns the volume of a tone up and down, twice a second. `Mix` sets how far, here 6 decibels each way:

```rust
use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
use tutti_nodes_gain::{Gain, Mix};
use tutti_nodes_modulation::tutti_units::{Amplitude, Db, Hz};
use tutti_nodes_modulation::{Lfo, LfoWave};
use tutti_nodes_oscillator::{Oscillator, OscillatorWave};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
    let (lfo, _rate) = Lfo::<f32>::new(LfoWave::Sine, Hz::new(2.0));
    let (depth, _) = Mix::new(
        ChannelMap::MONO,
        &[tutti_nodes_modulation::tutti_units::Gain::new(6.0)],
    );
    let (volume, _) = Gain::new(ChannelMap::MONO, Db::new(-6.0));

    // Add the four nodes and a speaker, each under a key you choose.
    let [tone_key, lfo_key, depth_key, volume_key] = [1, 2, 3, 4].map(NodeKey::new);
    let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
    let [lfo_out] = graph.add(lfo_key, lfo)?.audio_outputs().indices()?;
    let ports = graph.add(depth_key, depth)?;
    let [depth_in, _] = ports.audio_inputs().indices()?;
    let [depth_out] = ports.audio_outputs().indices()?;
    let ports = graph.add(volume_key, volume)?;
    let [signal, control] = ports.audio_inputs().indices()?;
    let [volume_out] = ports.audio_outputs().indices()?;
    let speaker = graph.add_output(NodeKey::new(5), ChannelMap::MONO)?;

    // The sound: tone to volume, volume to speaker.
    graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(volume_key, signal)))?;
    graph.connect(Wire::audio(Port::new(volume_key, volume_out), speaker))?;
    // The modulation: LFO to depth, depth to the volume's control input.
    graph.connect(Wire::audio(Port::new(lfo_key, lfo_out), Port::new(depth_key, depth_in)))?;
    graph.connect(Wire::audio(Port::new(depth_key, depth_out), Port::new(volume_key, control)))?;
    graph.commit()?;

    // On the audio thread: play half a second, one cycle of the LFO, in blocks of 10 ms.
    let mut peaks = Vec::new();
    for _ in 0..50 {
        renderer.render(Samples::new(480), |_, _, planes| {
            peaks.push(planes.plane(0).iter().fold(0.0f32, |p, x| p.max(x.abs())));
        });
    }
    // A quarter of the way the gain is -6 + 6 = 0 dB: full size.
    assert!((peaks[12] - 1.0).abs() < 0.02);
    // Three quarters of the way it is -6 - 6 = -12 dB: a quarter of the size.
    assert!((peaks[37] - 0.25).abs() < 0.01);
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-modulation/src/lib.rs) explains the wiring and says which source to use for what. Build it with `cargo doc --open -p tutti-nodes-modulation`.

The optional `serde` feature saves and loads the settings, such as the wave of an LFO. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
