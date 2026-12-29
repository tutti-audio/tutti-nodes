//! [`HostedPlugin`]: a plugin as one value.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tutti_buffers::{Float, MaxBlock};
use tutti_graph_node::{RenderConfig, RenderMode, Running};
use tutti_plugin::PluginId;
use tutti_plugin::{
    Activation, Capacity, Error, ErrorKind, Failed, Host, Layout, PluginSource, ProcessMode, Setup,
};
use tutti_plugin_types::{PortConfig, PortConfigId};
use tutti_units::SampleRate;

use crate::block::PlayingPlugin;
use crate::hosting::{Hosting, InServer};
use crate::losses::{LossCounters, PluginLosses};
use crate::node::{NodeError, PluginNode, PluginNodeConfig};
use crate::params::{ParamCells, PluginControls, WriteRoute};
use crate::placeholder;
use crate::port_choice::PortChoice;
use crate::saved::{PluginSettings, SavedPlugin};
use crate::shared_plugin::{ActivatedPlugin, SharedPlugin};

/// Which loaded plugin it is, as [`HostedPlugin::instance_id`] returns it.
///
/// A [`PluginId`] names the product, which you may load many times; this names one of them. No two
/// loaded plugins or placeholders of a process have the same, also not one after the other. Every
/// handle of a plugin has its, and [`reload`](HostedPlugin::reload) keeps it. It is of no use in
/// another run of your program, so do not save it.
///
/// Keep it beside a plugin's [events](crate::PluginEvents), or in your own tables, to find which
/// plugin an event is of without a handle, which would keep the plugin open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PluginInstanceId(u64);

impl PluginInstanceId {
    /// One no plugin of the process has had.
    pub(crate) fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // At a thousand million loads a second it comes round after 500 years.
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// Whether a hosted plugin plays, as [`HostedPlugin::state`](HostedPlugin) returns it.
///
/// It has the shape of the state of a sound device and of a MIDI port.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum PluginState {
    /// It is loaded and its nodes play it.
    Running,
    /// It is being deactivated and activated again, or loaded again. Its nodes are silent.
    Restarting,
    /// It stands in for a plugin that could not be loaded:
    /// [`HostedPlugin::placeholder`](HostedPlugin::placeholder) or
    /// [`placeholder_in_process`](HostedPlugin::placeholder_in_process).
    Placeholder,
    /// Its server ended, or it could not be activated again, and the error says which. Its nodes
    /// are silent until it is loaded again.
    Ended(Error),
}

/// How the graph a plugin plays in runs, and how much a block of it holds.
///
/// What an app chooses of the plugin itself, and keeps with its project, is in
/// [`PluginSettings`].
///
/// # Examples
///
/// ```
/// use tutti_nodes_plugin::HostedConfig;
/// use tutti_nodes_plugin::tutti_graph_node::RenderConfig;
///
/// let config = HostedConfig::new(&RenderConfig::default()); // as the graph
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
    /// The settings the plugin was loaded with. They are no part of what a config says: each
    /// call that takes a config sets them from its own argument.
    pub(crate) settings: PluginSettings,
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
            settings: PluginSettings::default(),
        }
    }

    /// Sets how many events, parameter changes and notes fit in one block.
    #[must_use]
    pub fn with_capacity(mut self, capacity: Capacity) -> Self {
        self.capacity = capacity;
        self
    }

    pub(crate) fn port_choice(&self) -> PortChoice {
        PortChoice {
            config: self.settings.port_config,
            layout: self.settings.layout.clone(),
        }
    }

    pub(crate) fn setup(&self, layout: Layout) -> Setup {
        Setup::new(self.sample_rate, self.max_block, layout)
            .with_mode(self.mode)
            .with_capacity(self.capacity)
    }
}

/// What a [`PluginNode`] is made for, as [`HostedPlugin::node_version`] and
/// [`PluginNode::version`] return it: a plugin, with the ports and latency it then has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeVersion {
    pub(crate) instance: PluginInstanceId,
    pub(crate) count: u32,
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
/// an export while it plays, use a second instance: [save](Self::save) this one, and load it
/// [from that](HostedPlugin::load_saved).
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
/// [`block_timeout`](PluginNodeConfig::block_timeout) once, and is silent from then on. The server
/// is ended once the plugin has been in one block, or one call, for longer than its
/// [`Timeouts`](tutti_plugin::server::Timeouts) allow, and then
/// [`PluginEvent::Ended`](crate::PluginEvent::Ended) follows. They have limits from the start: 10
/// seconds for a block, 30 for a call, and 300 for a call a plugin may rightly take long for, such
/// as loading it, saving and restoring its state and opening its window. One you take away, such
/// as with [`without_block`](tutti_plugin::server::Timeouts::without_block), leaves such a plugin
/// silent, or waited for, until you end the server.
///
/// A plugin that hangs outside a block, such as while it is asked for its state, keeps the thread
/// that serves your work queue waiting, and with it the work of every plugin of that queue. Your
/// own thread waits for nothing. An item of the plugin's [menu](HostedPlugin::run_menu_item) has
/// no limit, as its reply comes when the user has closed the dialog: end the
/// [server](Self::server) of one that hangs there.
pub struct HostedPlugin<F: Float = f32, S: Hosting = InServer> {
    pub(crate) shared: Arc<SharedPlugin<S::Processor<F>>>,
    pub(crate) config: HostedConfig,
    pub(crate) hosting_data: S::HostingData<F>,
}

impl<F: Float, S: Hosting> HostedPlugin<F, S> {
    /// Returns what a node of this plugin is made for now. A node whose
    /// [`version`](PluginNode::version) is another one is silent for good: make a new one.
    ///
    /// It changes when the plugin comes back with other ports or latency, also where they are
    /// later what they were before. [`PluginEvent::NeedsNewNode`](crate::PluginEvent) says when.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use tutti_nodes_plugin::{HostedPlugin, PluginNode};
    ///
    /// fn needs_a_new_node(plugin: &HostedPlugin, node: &PluginNode) -> bool {
    ///     node.version() != plugin.node_version()
    /// }
    /// ```
    #[must_use]
    pub fn node_version(&self) -> NodeVersion {
        NodeVersion {
            instance: self.shared.instance_id,
            count: self
                .shared
                .ports_and_latency_version
                .load(Ordering::Acquire),
        }
    }

    /// Creates a node that runs this plugin, to add to a graph.
    ///
    /// Make one whenever its ports, its wires or its settings change, and replace the old one
    /// under its key. A plugin plays in one place at a time: the node made last.
    ///
    /// # Errors
    ///
    /// [`NodeError`] if the config asks for a control input the plugin cannot have.
    pub fn node(&self, config: PluginNodeConfig) -> Result<PluginNode<F, S>, NodeError> {
        PluginNode::new(&self.shared, S::node_keep_alive(&self.hosting_data), config)
    }

    /// Returns the plugin's parameters, each a value to read and write.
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

    /// Returns which product this is: the same for every time it is loaded. See
    /// [`instance_id`](Self::instance_id) for this one.
    #[must_use]
    pub fn plugin_id(&self) -> PluginId {
        self.shared.plugin_id.clone()
    }

    /// Returns which loaded plugin this is: two handles have the same one where they are of one
    /// plugin.
    #[must_use]
    pub fn instance_id(&self) -> PluginInstanceId {
        self.shared.instance_id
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
    plugin_identity: PluginIdentity,
    cells: Arc<ParamCells>,
    (counters, losses): (LossCounters, PluginLosses),
) -> Arc<SharedPlugin<P>> {
    let playing = PlayingPlugin::new(
        &description,
        config.settings.groups,
        config.settings.bend_range,
        counters.clone(),
    );
    Arc::new(SharedPlugin::new(
        Some(processor),
        playing,
        cells,
        description,
        (
            config.port_choice(),
            (config.settings.groups, config.settings.bend_range),
        ),
        plugin_identity,
        (counters, losses),
    ))
}

/// What a plugin says of itself, which no restart changes.
pub(crate) struct PluginIdentity {
    pub(crate) plugin_id: PluginId,
    pub(crate) name: String,
    pub(crate) vendor: Option<String>,
    pub(crate) version: Option<String>,
}

/// What a placeholder's handle shares: the saved ports and cells, and no plugin.
pub(crate) fn shared_placeholder<P>(saved: SavedPlugin) -> Arc<SharedPlugin<P>> {
    let description = placeholder::describe(&saved);
    let (counters, losses) = PluginLosses::new();
    let settings = &saved.settings;
    let playing = PlayingPlugin::new(
        &description,
        settings.groups,
        settings.bend_range,
        counters.clone(),
    );
    let mut shared = SharedPlugin::new(
        None,
        playing,
        placeholder::cells(&saved),
        description,
        (
            PortChoice::default(),
            (settings.groups, settings.bend_range),
        ),
        PluginIdentity {
            plugin_id: saved.id.clone(),
            name: saved.name.clone(),
            vendor: saved.vendor.clone(),
            version: saved.version.clone(),
        },
        (counters, losses),
    );
    shared.placeholder = Some(Box::new(saved));
    Arc::new(shared)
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

/// Makes a plugin that cannot be bypassed no error where a saved value says to bypass it: it
/// plays.
pub(crate) fn skip_unsupported(bypassed: Result<(), Error>) -> Result<(), Error> {
    match bypassed {
        Err(error) if error.kind() == ErrorKind::Unsupported => Ok(()),
        bypassed => bypassed,
    }
}

/// A failure whose error ends with the file and the id of `source`, as the errors of a load do.
pub(crate) fn named<T>(failed: Failed<T>, source: &PluginSource) -> Failed<T> {
    let (back, error) = failed.into_parts();
    Failed::new(back, error.with_plugin(source))
}

/// The error of a saved value of another plugin than `id`.
pub(crate) fn check_saved_id(saved: &SavedPlugin, id: &PluginId, call: &str) -> Result<(), Error> {
    if saved.id == *id {
        return Ok(());
    }
    Err(Error::new(
        ErrorKind::InvalidInput,
        format!("{call}: saved from {}, and this plugin is {id}", saved.id),
    ))
}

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
