//! [`HostedPlugin`]: a plugin as one value.

use std::fmt;
use std::sync::Arc;

use tutti_buffers::{Float, MaxBlock};
use tutti_graph_node::{RenderConfig, RenderMode, Running};
use tutti_midi_receiver::ChannelSettings;
use tutti_plugin::PluginId;
use tutti_plugin::{
    Activation, Capacity, Error, ErrorKind, Host, Layout, PluginSource, ProcessMode, Setup, State,
};
use tutti_plugin_types::{PortConfig, PortConfigId};
use tutti_ump::function_block::GroupsSpanned;
use tutti_units::{SampleRate, Semitones};

use crate::block::PlayingPlugin;
use crate::hosting::{Hosting, InServer};
use crate::losses::{LossCounters, PluginLosses};
use crate::node::{NodeError, PluginNode, PluginNodeConfig};
use crate::params::{ParamCells, PluginControls, WriteRoute};
use crate::port_choice::PortChoice;
use crate::shared_plugin::{ActivatedPlugin, SharedPlugin};

/// What a plugin is loaded with: what stays as it is for every node it has.
///
/// # Examples
///
/// ```
/// use tutti_nodes_plugin::HostedConfig;
/// use tutti_nodes_plugin::tutti_graph_node::RenderConfig;
/// use tutti_units::Semitones;
///
/// let config = HostedConfig::new(&RenderConfig::default()) // as the graph
///     .with_bend_range(Semitones::new(12.0));
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct HostedConfig {
    /// The graph's sample rate.
    pub sample_rate: SampleRate,
    /// The graph's largest block.
    pub max_block: MaxBlock,
    /// Whether the plugin plays in real time or renders offline, as the graph does.
    pub mode: ProcessMode,
    /// How many events, parameter changes and notes fit in one block.
    pub capacity: Capacity,
    /// The groups of each event input that are the plugin's.
    ///
    /// MIDI 2.0 has 16 *groups* of 16 channels each. The default is the first group alone. A
    /// plugin has no groups: channel 1 of each group is channel 1 of the plugin. Messages of other
    /// groups are counted in [`PluginLosses::unsupported`]. Each group takes a few hundred KiB.
    pub groups: GroupsSpanned,
    /// How far a full per-note pitch bend moves a note, until a message sets it. The default is
    /// 48 semitones.
    pub bend_range: Semitones,
    /// The state the plugin is loaded with, as [`HostedPlugin::save`] gave it. It gets it before
    /// it is activated, so its latency and ports are those of the state from the start.
    pub state: Option<State>,
    /// The port configuration to select before the plugin is activated, one of
    /// [`HostedPlugin::port_configs`] as your project saved it. `None` leaves the plugin's.
    pub port_config: Option<PortConfigId>,
    /// The audio ports to activate the plugin with, as your project saved them. `None` is the
    /// plugin's default ([`Layout::default_for`]).
    pub layout: Option<Layout>,
}

impl HostedConfig {
    /// Creates the config of a plugin for a graph that renders as `render` says.
    #[must_use]
    pub fn new(render: &RenderConfig) -> Self {
        let mode = match render.mode() {
            RenderMode::Offline => ProcessMode::Offline,
            _ => ProcessMode::Realtime,
        };
        Self {
            sample_rate: render.sample_rate(),
            max_block: render.max_block(),
            mode,
            capacity: Capacity::default(),
            groups: GroupsSpanned::MIN,
            bend_range: ChannelSettings::DEFAULT.per_note_pitch_bend_sensitivity(),
            state: None,
            port_config: None,
            layout: None,
        }
    }

    /// Sets how many events, parameter changes and notes fit in one block.
    #[must_use]
    pub fn with_capacity(mut self, capacity: Capacity) -> Self {
        self.capacity = capacity;
        self
    }

    /// Takes MIDI from the first `groups` groups of each event input.
    #[must_use]
    pub fn with_groups(mut self, groups: GroupsSpanned) -> Self {
        self.groups = groups;
        self
    }

    /// Sets how far a full per-note pitch bend moves a note, until a message sets it.
    #[must_use]
    pub fn with_bend_range(mut self, range: Semitones) -> Self {
        self.bend_range = range;
        self
    }

    /// Loads the plugin with `state`, as a project that is opened does.
    #[must_use]
    pub fn with_state(mut self, state: State) -> Self {
        self.state = Some(state);
        self
    }

    /// Selects the port configuration `id` before the plugin is activated.
    #[must_use]
    pub fn with_port_config(mut self, id: PortConfigId) -> Self {
        self.port_config = Some(id);
        self
    }

    /// Activates the plugin with the audio ports of `layout`.
    #[must_use]
    pub fn with_layout(mut self, layout: Layout) -> Self {
        self.layout = Some(layout);
        self
    }

    pub(crate) fn port_choice(&self) -> PortChoice {
        PortChoice {
            config: self.port_config,
            layout: self.layout.clone(),
        }
    }

    pub(crate) fn setup(&self, layout: Layout) -> Setup {
        Setup::new(self.sample_rate, self.max_block, layout)
            .with_mode(self.mode)
            .with_capacity(self.capacity)
    }
}

/// A plugin that is loaded and ready to play, as one value: the plugin itself, its parameters and
/// what you ask of it. A node of a graph borrows it for each block.
///
/// `S` is where it runs: [`InServer`], a process of its own, or
/// [`InProcess`](crate::InProcess), your own. A plugin in a server is loaded with
/// [`load`](Self::load), and it is `Send` and `Sync`: what has to be done for it now and then is
/// background work of the [`WorkQueue`](tutti_graph::WorkQueue) you give, and what happens to it
/// comes as [`PluginEvents`](crate::PluginEvents). A plugin in your process is loaded with
/// [`load_in_process`](Self::load_in_process), stays on the main thread, and asks you to call
/// [`try_next_event`](Self::try_next_event) now and then.
///
/// `F` is the sample type of the graphs it plays in. A plugin that takes no `f64` plays in an
/// `f64` graph too: it is given `f32`, converted at its ports
/// ([`is_converted_to_f32`](Self::is_converted_to_f32)).
///
/// # An input that goes silent
///
/// A MIDI input that sends Active Sensing and then nothing for over 330 ms, as when a cable is
/// pulled, has its notes ended and its pedals lifted, as MIDI 1.0 says. So has one that sends a
/// System Reset.
///
/// # One place at a time
///
/// A plugin plays in one place at a time: the node made last. Replace a node under its key, with
/// other wires or other [settings](PluginNodeConfig), and no block is lost, sounding notes go on,
/// and so do the notes the plugin plays itself. A second graph, or a second node, takes the plugin
/// from the first, which ends the notes and is silent from then on. To hear it in two places, as in
/// an export while it plays, use a second instance: [`try_clone_offline`](Self::try_clone_offline).
///
/// # While it restarts
///
/// While the plugin restarts its nodes are silent. The events at their inputs meanwhile go to it
/// with the first block after, up to 1024 of each node; past that every note it has sounding is
/// ended there, so that none hangs.
///
/// # Handles and dropping
///
/// A `HostedPlugin` of a server is a handle: a clone is of the same plugin, and it is `Send` and
/// `Sync`. Its nodes keep the plugin too, so you may drop every handle once a node is in a graph,
/// and the plugin plays on. It closes, off the audio thread, when its last handle and its last node
/// are gone, and its events end then.
///
/// A plugin in your own process stays on the thread it was made on, so no node can keep it and it
/// is not `Clone`. Dropping it closes it after the block that has it. A node of it still in a graph
/// is silent from then on, and ends the notes the plugin had sounding on its wires.
///
/// # A plugin that hangs
///
/// A plugin in a server that hangs keeps the audio thread waiting for the node's
/// [`block_limit`](PluginNodeConfig::block_limit) once, and is silent from then on. The server
/// ends it once it has been in one block for longer than
/// [`Timeouts::with_block`](tutti_plugin::server::Timeouts::with_block) allows, and then
/// [`PluginEvent::Ended`](crate::PluginEvent::Ended) follows. A server has no such limit unless
/// you give it one: without it the plugin stays silent until you end the server.
///
/// A plugin that hangs outside a block, such as while it is asked for its state, keeps the thread
/// that serves your work queue waiting, and with it the work of every plugin of that queue. Your
/// own thread waits for nothing.
/// [`Timeouts::with_call`](tutti_plugin::server::Timeouts::with_call) ends such a server too. So
/// give both limits.
pub struct HostedPlugin<F: Float = f32, S: Hosting = InServer> {
    pub(crate) shared: Arc<SharedPlugin<S::Processor<F>>>,
    pub(crate) config: HostedConfig,
    pub(crate) hosting_data: S::HostingData<F>,
}

impl<F: Float, S: Hosting> HostedPlugin<F, S> {
    /// Creates a node that runs this plugin, to add to a graph.
    ///
    /// Make one whenever its ports, its wires or its settings change, and replace the old one
    /// under its key. A plugin plays in one place at a time: the node made last.
    ///
    /// # Errors
    ///
    /// [`NodeError`] if the config asks for a control input the plugin cannot have.
    pub fn node(&self, config: PluginNodeConfig) -> Result<PluginNode<F, S>, NodeError> {
        PluginNode::new(&self.shared, S::node_hold(&self.hosting_data), config)
    }

    /// Returns the plugin's parameters, each a cell to read and write.
    #[must_use]
    pub fn controls(&self) -> PluginControls {
        PluginControls {
            cells: Arc::clone(&self.shared.cells),
        }
    }

    /// Returns what the plugin was activated with, such as its latency and its ports.
    #[must_use]
    pub fn activation(&self) -> Activation {
        self.shared.description.lock().activation.clone()
    }

    /// Returns whether the plugin takes `f32` alone while the graph is `f64`: its audio is then
    /// converted at each of its ports.
    #[must_use]
    pub fn is_converted_to_f32(&self) -> bool {
        self.shared.description.lock().is_converted
    }

    /// Returns which plugin this is.
    #[must_use]
    pub fn plugin_id(&self) -> PluginId {
        self.shared.plugin_id.clone()
    }

    /// Returns the plugin's name, to show to your user.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.shared.name
    }

    /// Returns the plugin's port configurations: whole sets of audio ports to choose from, as it
    /// had them when it was last activated. Only CLAP plugins have them.
    /// [`select_port_config`](Self::select_port_config) chooses one.
    #[must_use]
    pub fn port_configs(&self) -> Vec<PortConfig> {
        self.shared.description.lock().port_configs.offered.clone()
    }

    /// Returns the port configuration the plugin is in, if it says.
    #[must_use]
    pub fn current_port_config(&self) -> Option<PortConfigId> {
        self.shared.description.lock().port_configs.current
    }

    /// Returns the counts of what was lost.
    #[must_use]
    pub fn losses(&self) -> PluginLosses {
        self.shared.losses.clone()
    }

    /// Returns which of the plugin is heard, and since which frame of its node's output.
    ///
    /// The generation counts what changed the plugin as a whole: restarts, restores and reloads.
    #[must_use]
    pub fn running(&self) -> Running {
        self.shared.running.get()
    }
}

impl<F: Float, S: Hosting> Drop for HostedPlugin<F, S> {
    fn drop(&mut self) {
        let shared = &self.shared;
        S::drop_handle(&mut self.hosting_data, || shared.close());
    }
}

/// Another handle of the same plugin: what one changes, the others see.
impl<F: Float> Clone for HostedPlugin<F, InServer> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            config: self.config.clone(),
            hosting_data: Arc::clone(&self.hosting_data),
        }
    }
}

impl<F: Float, S: Hosting> fmt::Debug for HostedPlugin<F, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostedPlugin")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// What the nodes of a plugin and its `HostedPlugin` share, from a plugin that was just activated.
pub(crate) fn shared_plugin<P>(
    processor: P,
    config: &HostedConfig,
    description: ActivatedPlugin,
    (plugin_id, name): (PluginId, String),
    cells: Arc<ParamCells>,
    (counters, losses): (LossCounters, PluginLosses),
) -> Arc<SharedPlugin<P>> {
    let playing = PlayingPlugin::new(
        &description,
        config.groups,
        config.bend_range,
        counters.clone(),
    );
    Arc::new(SharedPlugin::new(
        processor,
        playing,
        cells,
        description,
        config.port_choice(),
        (plugin_id, name),
        (counters, losses),
    ))
}

/// How a written value of each parameter gets to the plugin, from what it says it takes.
pub(crate) fn write_route(is_pushed: bool, is_set: bool) -> WriteRoute {
    match (is_set, is_pushed) {
        (false, _) => WriteRoute::NotTaken,
        (true, true) => WriteRoute::IntoBlock,
        (true, false) => WriteRoute::ByController,
    }
}

/// What a plugin was loaded from, to load another like it. There is none for a plugin the app
/// loaded and handed over.
pub(crate) type Origin = Option<(PluginSource, Host)>;

/// The error of a call that loads another plugin, where there is nothing to load it from.
pub(crate) fn no_origin_error(call: &str) -> Error {
    Error::new(
        ErrorKind::Unsupported,
        format!(
            "{call}: this plugin was loaded by your program and handed over, so another one here \
             would lack what you did to it, such as binding it to an ARA document: load one, set \
             it up, and hand it over"
        ),
    )
}
