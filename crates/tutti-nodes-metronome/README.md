# tutti-nodes-metronome

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

A metronome for an audio graph: a click on every beat of the song, and a count-in before it.

- The first beat of each bar is accented.
- The clicks follow tempo changes, meter changes, loops and jumps, to the sample.
- Count in any number of bars before the song starts.
- Set the loudness, pitch and length of the clicks.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as this one, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-metronome = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-tempo = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A second of clicks at 120 beats per minute:

```rust
use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
use tutti_nodes_metronome::tutti_timeline::{Playback, Transport};
use tutti_nodes_metronome::{Metronome, Publisher};
use tutti_tempo::TempoMap;
use tutti_units::{Beat, Bpm, Frame, SampleRate};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // A song at 120 BPM in 4/4, playing from its start.
    let song = Transport::new(
        TempoMap::constant(Bpm::new(120.0).unwrap()),
        Default::default(), // 4/4
        SampleRate::HZ_48000,
        Samples::new(512),
    )
    .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::new(0.0) })?;
    let transport = Publisher::new(song);

    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    let (metronome, _controls) = Metronome::<f32>::new(&transport);
    let key = NodeKey::new(1);
    let [out] = graph.add(key, metronome)?.audio_outputs().indices()?;
    let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
    graph.connect(Wire::audio(Port::new(key, out), speaker))?;
    graph.commit()?;

    // On the audio thread: play one second.
    let mut heard = Vec::new();
    renderer.render(Samples::new(48_000), |_, _, planes| {
        heard.extend_from_slice(planes.plane(0));
    });

    let peak = |from: usize, to: usize| heard[from..to].iter().fold(0.0f32, |p, x| p.max(x.abs()));
    // A loud click on the first beat of the bar, a softer one half a second later.
    assert!((peak(0, 1_440) - 1.0).abs() < 0.01);
    assert!((peak(24_000, 25_440) - 0.7).abs() < 0.01);
    // Between them, silence.
    assert_eq!(peak(1_440, 24_000), 0.0);
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-metronome/src/lib.rs) shows how to count in. Build it with `cargo doc --open -p tutti-nodes-metronome`.

The optional `serde` feature saves and loads the sound of the clicks. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
