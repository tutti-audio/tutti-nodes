# tutti-nodes-plugin

A node for the tutti graph that runs a CLAP or VST 3 plugin or, on macOS, an Audio Unit, loaded with `tutti-plugin`.

`PluginNode::new` takes a plugin that runs inside your app. `PluginNode::in_server` takes one that runs in another process, with a limit on how long the audio thread waits for it. The rest is the same for both: the node has the plugin's audio and event ports, passes on its MIDI in both directions, tells it the transport and whether your app records, and gives any parameter a control input.

```rust,no_run
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::RenderConfig;
use tutti_nodes_plugin::tutti_plugin::in_process::Plugin;
use tutti_nodes_plugin::tutti_plugin::{Host, Layout, MainThreadMarker, Setup};
use tutti_nodes_plugin::tutti_timeline::Transport;
use tutti_nodes_plugin::{PluginNode, Publisher};
use tutti_param::Param;

// `recording` is one value for the whole app: hand it to every plugin node, and write it when a take starts and ends.
fn add(transport: &Publisher<Transport>, recording: &Param<bool>) -> Result<(), Box<dyn std::error::Error>> {
    let config = RenderConfig::default();
    let main_thread = MainThreadMarker::new().ok_or("not on the main thread")?;
    // A CLAP or VST 3 plugin is there at once. An Audio Unit comes later: ask again when your event loop has run.
    let mut plugin = Plugin::load("Filter.clap", &Host::new("my app", "1.0"), main_thread).try_recv()?;
    let cutoff = plugin.params()?.remove(0)?.id();
    let value = Param::new(plugin.value(cutoff)?);

    let layout = Layout::default_for(&plugin.ports()?);
    let setup = Setup::new(config.sample_rate(), config.max_block(), layout);
    let (mut controller, processor) = plugin.activate::<f32>(setup.clone())?;
    let (node, mut controls) = PluginNode::new(processor, &controller, &setup, transport);
    let mut node = node.with_recording(recording);
    // Connect an LFO or an automation node to this input to move the cutoff around `value`.
    let _cutoff_input = node.add_control(cutoff, &value)?;

    // Add the node to your graph; here it is prepared alone.
    let (_declaration, processor) = prepare_alone(&mut node, &config)?;

    // On the main thread, as often as you draw your window:
    for notice in controller.take_notices() {
        controls.notice(&notice);
    }

    // After the node is removed and the graph has dropped it:
    drop(processor);
    if let Some(processor) = controls.take_back() {
        controller.deactivate(processor)?;
    }
    Ok(())
}
```

## When the plugin asks for a restart

Some changes, such as a new latency, need the plugin deactivated and activated again. `take_notices` then returns `Notice::Restart`. Remove the node from the graph and commit. Once the graph has dropped the node, you get the plugin's processor back and can make a new node:

```rust,no_run
use tutti_nodes_plugin::tutti_plugin::in_process::{Controller, Processor};
use tutti_nodes_plugin::tutti_plugin::Setup;
use tutti_nodes_plugin::tutti_timeline::Transport;
use tutti_nodes_plugin::{PluginControls, PluginNode, Publisher};

type Made = (Controller, PluginNode<Processor<f32>>, PluginControls<Processor<f32>>);

fn restart(
    controller: Controller,
    processor: Processor<f32>, // from `PluginControls::take_back`
    setup: &Setup,
    transport: &Publisher<Transport>,
) -> Result<Made, Box<dyn std::error::Error>> {
    let stopped = controller.deactivate(processor)?;
    let (mut controller, mut processor) = stopped.plugin.activate::<f32>(setup.clone())?;
    // Values that were set but had not reached the plugin yet.
    for (id, value) in stopped.pending {
        controller.set(id, value)?;
    }
    let (node, controls) = PluginNode::new(processor, &controller, setup, transport);
    // Add the node to the graph, wire it as the old one was, and commit. The graph now knows the new latency.
    Ok((controller, node, controls))
}
```

If the reasons contain `RestartReasons::RELOAD`, close the plugin and load it again instead.

## Playing the song

To line up nodes with different latencies, the graph renders some of them ahead. So give each transport command the first frame that no node has rendered yet, and publish the result. Also tell the `Machine` regularly how far the graph has rendered: it then forgets the commands that are done, and has room for new ones.

```rust
use tutti_nodes_plugin::tutti_timeline::{At, Command, CommandError, Machine, Transport};
use tutti_nodes_plugin::Publisher;
use tutti_units::{Frame, Samples};

/// `rendered` is the count of frames the graph has rendered, `latency` is `Graph::output_latency`, and `spare` is what
/// the audio thread may render before it sees the change: a block or two.
fn play(
    machine: &mut Machine,
    transport: &Publisher<Transport>,
    rendered: Frame,
    latency: Samples,
    spare: Samples,
) -> Result<(), CommandError> {
    let from = rendered + latency + spare;
    if let Some(changed) = machine.command(Command::Play { at: At::NextBlock }, from)?.transport {
        transport.publish(changed.clone());
    }
    Ok(())
}

/// Call this now and then, such as once a frame of your window.
fn update(machine: &mut Machine, transport: &Publisher<Transport>, rendered: Frame) {
    if let Some(changed) = machine.advance(rendered) {
        transport.publish(changed.clone());
    }
}
```

Every node then starts on the same frame. If you publish too late, a node that was already past the frame joins in as soon as it can and counts the change in `transport_losses`.
