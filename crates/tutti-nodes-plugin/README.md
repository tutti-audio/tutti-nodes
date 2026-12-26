# tutti-nodes-plugin

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Runs a CLAP, VST 3 or Audio Unit plugin as a node of an audio graph.

- Put effects and instruments that other people made into your program.
- Run a plugin inside your program, or in a separate process so that its crash is not yours.
- Move any of its knobs with a signal, pass on its MIDI, and tell it the tempo.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as this one, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-plugin = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-oscillator = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-graph-node = { git = "https://github.com/tutti-audio/tutti-graph", rev = "b5feee0967f840597a62ef34b561d3a23527499f" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

Load a synthesizer plugin, send it to a speaker, and let a slow wave turn one of its knobs:

```rust,no_run
use std::thread;
use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
use tutti_graph_node::RenderConfig;
use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
use tutti_nodes_plugin::tutti_plugin::in_process::Plugin;
use tutti_nodes_plugin::tutti_plugin::param::Param;
use tutti_nodes_plugin::tutti_plugin::{Host, Layout, MainThreadMarker, Setup};
use tutti_nodes_plugin::tutti_timeline::Transport;
use tutti_nodes_plugin::tutti_timeline::tutti_tempo::TempoMap;
use tutti_nodes_plugin::{PluginNode, Publisher};
use tutti_units::{Amplitude, Bpm, Hz};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = RenderConfig::default(); // as the graph: 48 kHz, blocks of 512
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // Load the plugin, on the main thread.
    let main_thread = MainThreadMarker::new().ok_or("not on the main thread")?;
    let host = Host::new("my app", "1.0");
    // A CLAP or VST 3 plugin is there at once. An Audio Unit comes later: ask again
    // when your event loop has run.
    let mut plugin = Plugin::load("Synth.clap", &host, main_thread).try_recv()?;
    let knob = plugin.params()?.remove(0)?.id(); // its first parameter
    let value = Param::new(plugin.value(knob)?);

    // Activate it: it now has a controller, for this thread, and a processor, for the node.
    let layout = Layout::default_for(&plugin.ports()?);
    let setup = Setup::new(config.sample_rate(), config.max_block(), layout);
    let (mut controller, processor) = plugin.activate::<f32>(setup.clone())?;

    // Make the node. A plugin is told the tempo and the position of the song.
    let transport = Publisher::new(Transport::new(
        TempoMap::constant(Bpm::new(120.0).ok_or("a tempo")?),
        Default::default(),
        config.sample_rate(),
        config.max_block().samples(),
    ));
    let (mut node, mut controls) = PluginNode::new(processor, &controller, &setup, &transport);
    let knob_input = node.add_control(knob, &value)?;

    // Add it, a slow wave and a speaker to the graph, and wire them.
    let (lfo, _) = Oscillator::<f32>::new(
        OscillatorWave::Sine,
        Hz::new(0.5),
        Amplitude::new(0.2).ok_or("an amplitude")?,
    );
    let (lfo_key, plugin_key) = (NodeKey::new(1), NodeKey::new(2));
    let [lfo_out] = graph.add(lfo_key, lfo)?.audio_outputs().indices()?;
    let [plugin_out] = graph.add(plugin_key, node)?.audio_outputs().indices()?;
    let speaker = graph.add_output(NodeKey::new(3), ChannelMap::STEREO)?;
    graph.connect(Wire::audio(
        Port::new(lfo_key, lfo_out),
        Port::new(plugin_key, knob_input),
    ))?;
    graph.connect(Wire::audio(Port::new(plugin_key, plugin_out), speaker))?;
    graph.commit()?;

    // Render on another thread, never the one that loaded the plugin.
    let audio = thread::spawn(move || {
        renderer.render(Samples::new(48_000), |_, _, _planes| { /* play them */ });
    });

    // On the main thread, pass the plugin's notices to the node now and then.
    for notice in controller.take_notices() {
        controls.notice(&notice);
    }
    audio.join().map_err(|_| "the audio thread panicked")?;
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-plugin/src/lib.rs) also restarts a plugin and plays the song. Build it with `cargo doc --open -p tutti-nodes-plugin`.

The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release. A browser runs no plugins, so on `wasm32` the crate is empty. Audio Units run on macOS only.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
