# tutti-nodes-plugin

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml)

Plays a CLAP, VST 3 or Audio Unit plugin as a node of an audio graph.

A *plugin* is an effect or an instrument made by someone else, which your program loads while it runs. It lives in a
*slot* from [`tutti-plugin-slot`](https://github.com/tutti-audio/tutti-plugin), which loads, saves, replaces and
restarts it. This crate's node is the slot's place in a graph from [tutti-graph](https://github.com/tutti-audio/tutti-graph).

- One node for a plugin in a separate process and one inside your program.
- MIDI in and out, the transport, and a control input for any knob.
- While the slot has no plugin, an effect passes its input on and an instrument is silent.

A control input is for a knob that can be automated or modulated, and a node has at most 64 audio inputs, the plugin's
own among them. Knobs are named by their id. To find one by the name the plugin gives it, ask the plugin for its
parameters (`slot.instance_mut()`, then `params()`), take the one with that name, and give its id to
`controls.params.param`.

Take the slot's events often. A plugin that asks for a block, or says its tail is another, wakes its node only once
they are taken.

## Example

```toml
[dependencies]
tutti-nodes-plugin = { git = "https://github.com/tutti-audio/tutti-nodes" }
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph", rev = "0e9f2ef5e1da08c09cb8df512241a353c3b526db" }
# The slot, with the hosting you want: here a plugin in a server process.
tutti-plugin-slot = { git = "https://github.com/tutti-audio/tutti-plugin", features = ["server"] }
tutti-plugin-client = { git = "https://github.com/tutti-audio/tutti-plugin" }
tutti-plugin-server = { git = "https://github.com/tutti-audio/tutti-plugin", features = ["clap", "vst3"] }
```

Each `rev` must be the one in tutti-nodes' [`Cargo.toml`](https://github.com/tutti-audio/tutti-nodes/blob/main/Cargo.toml),
or Cargo builds two copies of a crate whose types do not match.

Put a synthesizer plugin in a slot, send its node to a speaker, and make the next node when the slot asks for one:

```rust,no_run
use std::thread;
use std::time::Duration;

use tutti_graph::{Graph, NodeKey, Port, Wire};
use tutti_nodes_plugin::tutti_graph_node::RenderConfig;
use tutti_nodes_plugin::tutti_plugin_slot::tutti_rt_notify::Notifiers;
use tutti_nodes_plugin::tutti_plugin_slot::{PluginSlot, SlotEvent};
use tutti_nodes_plugin::tutti_plugin_types::{Host, Layout, PluginSource, Setup};
use tutti_nodes_plugin::tutti_timeline::Transport;
use tutti_nodes_plugin::tutti_timeline::tutti_tempo::TempoMap;
use tutti_nodes_plugin::tutti_units::Bpm;
use tutti_nodes_plugin::{PluginNode, PluginNodeConfig, TransportPublisher};
use tutti_plugin_client::{Plugin, Reports, Server, Timeouts};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The server of the plugin is this program again.
    if tutti_plugin_server::started_as_server() {
        std::process::exit(tutti_plugin_server::run().into());
    }
    let config = RenderConfig::default(); // as the graph: 48 kHz, blocks of 512
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // Load the plugin and put it in a slot.
    let server = Server::spawn(std::env::current_exe()?, Timeouts::new()).wait()?;
    let host = Host::new("my app", "1.0");
    let mut loaded = server.load(PluginSource::from("Synth.clap"), &host).wait()?;
    let layout = Layout::default_for(&loaded.0.ports().wait()?);
    let setup = Setup::new(config.sample_rate(), config.max_block(), layout);
    let (notifiers, tick) = Notifiers::new();
    let tick = tick.ok_or("no tick for the notifiers")?;
    thread::spawn(move || tick.run());
    let mut slot = PluginSlot::<(Plugin, Reports)>::new(setup, &notifiers);
    let call = slot.install(loaded)?;
    slot.wait(call)?;

    // A plugin is told the tempo and the position of the song.
    let transport = TransportPublisher::new(Transport::new(
        TempoMap::constant(Bpm::new(120.0).ok_or("a tempo")?),
        Default::default(),
        config.sample_rate(),
        config.max_block().samples(),
    ));

    // Make a node for the slot, and add it like any other.
    let (node, mut controls) = PluginNode::new(&mut slot, PluginNodeConfig::new(&transport))?;
    let key = NodeKey::new(1);
    let speaker = NodeKey::new(2);
    let declaration = graph.add(key, node).map_err(|error| error.to_string())?;
    let (out, channels) = declaration.audio_outputs().iter().next().ok_or("no output")?;
    let speaker = graph.add_output(speaker, *channels)?;
    graph.connect(Wire::audio(Port::new(key, out), speaker))?;
    graph.commit()?;

    // The audio thread calls `renderer.render` for each block of the device.
    thread::spawn(move || loop {
        renderer.render(config.max_block().samples(), |_, _, _planes| {});
    });

    loop {
        while let Some(event) = slot.try_next_event() {
            // The node is out of date: make the next one from its controls and add it under the
            // same key. The notes go on.
            if matches!(
                event,
                SlotEvent::NeedsNewProcessor | SlotEvent::ParamsReplaced | SlotEvent::Started { .. }
            ) {
                let config = PluginNodeConfig::new(&transport).continuing(&controls);
                let (node, next) = PluginNode::new(&mut slot, config)?;
                controls = next;
                graph.remove(key)?;
                graph.add(key, node).map_err(|error| error.to_string())?;
                graph.connect(Wire::audio(Port::new(key, out), speaker))?;
                graph.commit()?;
            }
        }
        thread::sleep(Duration::from_millis(16));
    }
}
```

## ARA

An ARA plugin edits the sound of clips. Bind it to your document before you ask for its ports and install it in the
slot, as the ARA chapter of the [`tutti-plugin-slot`](https://github.com/tutti-audio/tutti-plugin) crate docs tells.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-nodes/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
