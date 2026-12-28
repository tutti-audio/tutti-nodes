# tutti-nodes-delay

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Echo and movement effects for an audio graph: hear a sound again later, or make it swirl and waver.

- A delay with repeats, timed in seconds or in notes at a song's tempo.
- Chorus, flanger, vibrato and phaser, free-running or locked to the song.
- Move the controls from any thread, or let another signal move them.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as these, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-delay = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-oscillator = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "a009d9ff28c79262050de36339638eedb022304e" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A tone comes out of a delay 10 ms late:

```rust
use tutti_graph::{Graph, NodeKey, Samples};
use tutti_nodes_delay::tutti_buffers::ChannelMap;
use tutti_nodes_delay::tutti_units::{Amplitude, Feedback, Hz, Seconds};
use tutti_nodes_delay::{DelayTime, FeedbackDelay};
use tutti_nodes_oscillator::{Oscillator, OscillatorWave};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // The tone, and a delay of 10 ms with no repeats.
    let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(440.0), Amplitude::UNITY);
    let longest = DelayTime::new(Seconds::new(1.0)).unwrap();
    let (echo, _knobs) = FeedbackDelay::new(
        ChannelMap::MONO,
        longest,
        Seconds::new(0.01),
        Feedback::NEUTRAL,
    )?;

    // Add the two nodes and a speaker, each under a key you choose.
    let (tone_key, echo_key) = (NodeKey::new(1), NodeKey::new(2));
    graph.add(tone_key, tone)?;
    graph.add(echo_key, echo)?;
    let speaker = NodeKey::new(3);
    graph.add_output(speaker, ChannelMap::MONO)?;

    // Wire them: tone to delay, delay to speaker.
    graph.connect_audio(tone_key, echo_key)?;
    graph.connect_audio(echo_key, speaker)?;
    graph.commit()?;

    // On the audio thread: play 10 ms at a time, and note the loudest sample.
    let mut loudest = || {
        let mut peak = 0.0f32;
        renderer.render(Samples::new(480), |_, _, planes| {
            peak = planes.plane(0).iter().fold(peak, |p, x| p.max(x.abs()));
        });
        peak
    };
    assert_eq!(loudest(), 0.0); // the tone has not come out yet
    assert!(loudest() > 0.99); // here it is, 10 ms late
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-delay/src/lib.rs) times a delay in notes to a song's tempo, and says which node to use for what. Build it with `cargo doc --open -p tutti-nodes-delay`.

The optional `serde` feature saves and loads settings. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
