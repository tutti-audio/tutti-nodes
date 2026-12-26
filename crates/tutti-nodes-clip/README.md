# tutti-nodes-clip

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Plays recordings in an audio graph: clips placed on a timeline, and a preview player.

- Put a recording at a point of a song, and hear it there, through loops and jumps.
- Play files too long to keep in memory.
- Change the speed with or without the pitch, fade in and out, and cut nothing hard.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as these, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-clip = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-graph-node = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-buffers = { git = "https://github.com/tutti-audio/tutti-buffers", rev = "c7a169b9d93cc75959d4bd389025eefb3ce7f18a" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A recording placed on beat 1 of a song at 120 beats a minute is heard from frame 24 000 on:

```rust
use std::sync::Arc;
use tutti_buffers::AudioBuf;
use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
use tutti_graph_node::RenderConfig;
use tutti_nodes_clip::tutti_dsp_sample::SampleLayout;
use tutti_nodes_clip::tutti_timeline::tutti_tempo::TempoMap;
use tutti_nodes_clip::tutti_timeline::{Playback, Transport};
use tutti_nodes_clip::{Clip, ClipAudio, ClipValue, Publisher};
use tutti_units::{Beat, Bpm, Frame, SampleRate};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = RenderConfig::default(); // as the graph: 48 kHz
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // A song at 120 BPM that plays from beat 0.
    let transport = Transport::new(
        TempoMap::constant(Bpm::new(120.0).unwrap()),
        Default::default(), // the meter, such as 4/4
        SampleRate::HZ_48000,
        Samples::new(512),
    )
    .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })?;
    let transport = Publisher::new(transport);

    // The node goes into the graph. You keep the handle, which says what it plays.
    let (clip, mut handle) = Clip::<f32>::new(&config, ChannelMap::MONO, &transport);
    let take = Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.5f32; 100]));
    let layout = SampleLayout::new(take.frames())?; // the whole take, once, forward
    handle.set(ClipValue::new(ClipAudio::Float(take), layout, Beat::new(1.0)))?;

    let key = NodeKey::new(1);
    let [out] = graph.add(key, clip)?.audio_outputs().indices()?;
    let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
    graph.connect(Wire::audio(Port::new(key, out), speaker))?;
    graph.commit()?;

    // On the audio thread.
    let mut heard = Vec::new();
    renderer.render(Samples::new(24_200), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
    assert_eq!(heard[23_999], 0.0);
    assert_eq!(heard[24_000], 0.5); // beat 1
    assert_eq!(heard[24_099], 0.5); // the last frame of the take
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-clip/src/lib.rs) says which node to use for what, and what many clips cost. [`examples/record.rs`](examples/record.rs) records a take and places it where it was played. Build the pages with `cargo doc --open -p tutti-nodes-clip --all-features`.

The optional feature `fft` adds clips that keep their pitch at another speed, and `serde` saves and loads what a project keeps of a clip. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
