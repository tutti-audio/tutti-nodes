# tutti-nodes-reverb

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Reverb for an audio graph: put a room, a hall, a plate or a spring around a sound.

- Ready-made rooms and halls, a studio plate and a guitar amplifier's spring.
- With the `fft` feature, the recording of a real room, and a tail that climbs in pitch.
- Move the controls from any thread, or let another signal move them.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as these, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-reverb = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-oscillator = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
tutti-buffers = { git = "https://github.com/tutti-audio/tutti-buffers", rev = "c7a169b9d93cc75959d4bd389025eefb3ce7f18a" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A tone goes into a room that answers a tenth of a second later:

```rust
use tutti_buffers::ChannelMap;
use tutti_graph::{Graph, NodeKey, Port, Samples, Wire};
use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
use tutti_nodes_reverb::Freeverb;
use tutti_units::{Amplitude, Hz, Seconds};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // A node comes with its knobs. The node goes into the graph, and you keep the knobs.
    let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
    let (room, knobs) = Freeverb::new(ChannelMap::MONO);
    knobs.pre_delay.store(Seconds::new(0.1));

    // Add the two nodes and a stereo speaker pair, each under a key you choose.
    let (tone_key, room_key) = (NodeKey::new(1), NodeKey::new(2));
    let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
    let ports = graph.add(room_key, room)?;
    let [signal, ..] = ports.audio_inputs().indices::<6>()?; // then five control inputs
    let [wet] = ports.audio_outputs().indices()?;
    let speakers = graph.add_output(NodeKey::new(3), ChannelMap::STEREO)?;

    // Wire them: tone to reverb, reverb to speakers.
    graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(room_key, signal)))?;
    graph.connect(Wire::audio(Port::new(room_key, wet), speakers))?;
    graph.commit()?;

    // On the audio thread: play, and note the loudest sample of the left speaker.
    let mut loudest = |frames| {
        let mut peak = 0.0f32;
        renderer.render(Samples::new(frames), |_, _, planes| {
            peak = planes.plane(0).iter().fold(peak, |p, x| p.max(x.abs()));
        });
        peak
    };
    assert_eq!(loudest(4_800), 0.0); // still in the pre-delay
    assert!(loudest(4_800) > 0.0); // the room answers
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-reverb/src/lib.rs) says which node to use for what. Build it with `cargo doc --open -p tutti-nodes-reverb`.

The optional `fft` feature adds the convolution and shimmer reverbs, and `serde` saves and loads settings. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
