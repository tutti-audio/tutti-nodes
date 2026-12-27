# tutti-nodes-plugin

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Runs a CLAP, VST 3 or Audio Unit plugin as a node of an audio graph.

- Put effects and instruments that other people made into your program.
- Run a plugin in a separate process, so that its crash is not yours, or inside your program.
- Change its wires and settings while it plays: the plugin goes on, and no note is cut.
- Move any of its knobs with a signal, pass on its MIDI, and tell it the tempo.
- Set a plugin up yourself first, such as to use ARA (feature `ara`), and hand it over.

The graph itself is [tutti-graph](https://github.com/tutti-audio/tutti-graph): it joins *nodes*, such as this one, with wires and plays the result.

## Example

```toml
[dependencies]
tutti-nodes-plugin = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-nodes-oscillator = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "931da07d314fe4f5bd58fb7eaa06af9b9ae859f9" }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

Load a synthesizer plugin, send it to a speaker, and let a slow wave turn one of its knobs:

```rust,no_run
use std::thread;
use std::time::Duration;
use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Samples, Wire};
use tutti_nodes_oscillator::{Oscillator, OscillatorWave};
use tutti_nodes_plugin::tutti_graph_node::RenderConfig;
use tutti_nodes_plugin::tutti_plugin::{ChildProgram, Host};
use tutti_nodes_plugin::tutti_plugin::server::{Server, Timeouts};
use tutti_nodes_plugin::tutti_timeline::Transport;
use tutti_nodes_plugin::tutti_timeline::tutti_tempo::TempoMap;
use tutti_nodes_plugin::tutti_units::{Amplitude, Bpm, Hz};
use tutti_nodes_plugin::{HostedConfig, HostedPlugin, PluginNodeConfig, TransportPublisher};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Before anything else: the server of the plugin is this program again.
    let program = ChildProgram::init()?;
    let config = RenderConfig::default(); // as the graph: 48 kHz, blocks of 512
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // Load the plugin. Its work goes on the graph's queue: serve that on a thread of its own.
    let queue = parts.work_queue;
    let work = queue.clone();
    thread::spawn(move || work.run(|_, error| eprintln!("{error}")));
    let timeouts = Timeouts::new()
        .with_spawn(Duration::from_secs(10))
        // A plugin that hangs in a block is ended.
        .with_block(Duration::from_secs(5));
    let server = Server::spawn(program, timeouts).recv()?;
    let host = Host::new("my app", "1.0");
    let (plugin, events) = HostedPlugin::<f32>::load(
        &server,
        "Synth.clap",
        &host,
        HostedConfig::new(&config),
        &queue,
    )
    .recv()?;

    // Its parameters are cells, found by name, and saved and shown like those of any node.
    let cutoff = plugin.controls().find("Cutoff").ok_or("no such parameter")?;
    cutoff.store(tutti_nodes_plugin::tutti_units::Normalized::new(0.5).ok_or("a value")?);
    let knob = plugin.controls().id_of("Cutoff").ok_or("no such parameter")?;

    // Make a node. A plugin is told the tempo and the position of the song.
    let transport = TransportPublisher::new(Transport::new(
        TempoMap::constant(Bpm::new(120.0).ok_or("a tempo")?),
        Default::default(),
        config.sample_rate(),
        config.max_block().samples(),
    ));
    let node = plugin.node(PluginNodeConfig::new(&transport).with_control_input(knob))?;
    let knob_input = node.control_input(knob).ok_or("asked for above")?;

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

    let audio = thread::spawn(move || {
        renderer.render(Samples::new(48_000), |_, _, _planes| { /* play them */ });
    });
    for event in events {
        println!("{event:?}"); // until the plugin is dropped
    }
    audio.join().map_err(|_| "the audio thread panicked")?;
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-nodes/blob/main/crates/tutti-nodes-plugin/src/lib.rs) also says what to do when a plugin changes, and plays the song. Build it with `cargo doc --open -p tutti-nodes-plugin`.

The crate needs the standard library, 64-bit atomics and Rust 1.100 or later; that minimum is raised only in a minor release. A browser runs no plugins, so on `wasm32` the crate is empty. Audio Units run on macOS only.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
