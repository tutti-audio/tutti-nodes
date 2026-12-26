# tutti-nodes-filter

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Filters for an audio graph: take highs or lows out of a sound, boost a band, or split it up.

- Low-pass and high-pass filters, clean or in the style of analog synthesizers.
- Equalizers: single bands, a tilt and a graphic equalizer.
- A crossover into bands, a DC blocker, a smoother and a comb.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as these, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-filter = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-oscillator = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A low-pass filter dulls a high tone, and is then opened while it plays:

```rust
use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
use tutti_nodes_filter::{Response, Svf};
use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
use tutti_units::{Amplitude, Hz, Q};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    let (tone, _) = Oscillator::<f32>::new(OscillatorWave::Sine, Hz::new(10_000.0), Amplitude::UNITY);
    let (filter, controls) =
        Svf::new(ChannelMap::MONO, Response::LowPass, Hz::new(1_000.0), Q::BUTTERWORTH);

    let (tone_key, filter_key) = (NodeKey::new(1), NodeKey::new(2));
    let [tone_out] = graph.add(tone_key, tone)?.audio_outputs().indices()?;
    let ports = graph.add(filter_key, filter)?;
    let [signal, _cutoff, _resonance] = ports.audio_inputs().indices()?;
    let [out] = ports.audio_outputs().indices()?;
    let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;

    graph.connect(Wire::audio(Port::new(tone_key, tone_out), Port::new(filter_key, signal)))?;
    graph.connect(Wire::audio(Port::new(filter_key, out), speaker))?;
    graph.commit()?;

    // On the audio thread: play 10 ms, and note the loudest sample.
    let mut loudest = || {
        let mut peak = 0.0f32;
        renderer.render(Samples::new(480), |_, _, planes| {
            peak = planes.plane(0).iter().fold(peak, |p, x| p.max(x.abs()));
        });
        peak
    };
    loudest(); // the filter starts up
    assert!(loudest() < 0.02); // ten times the cutoff: hardly anything is left

    // From any thread, at any time: open the filter.
    controls.cutoff.store(Hz::new(20_000.0));
    loudest();
    assert!(loudest() > 0.9); // the tone is back
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-filter/src/lib.rs) says which filter to use for what and how to move its knobs. Build it with `cargo doc --open -p tutti-nodes-filter`.

The optional `serde` feature saves and loads the settings, such as a filter's response. The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
