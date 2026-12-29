//! [`PluginNode`]: what the app adds to the graph.

use std::any::Any;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use thiserror::Error;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_graph_controls::{Control, Ports, PublishedValueReader};
use tutti_graph_node::{
    AudioInput, Declaration, FixedRate, MAX_PORTS_PER_KIND, Node, PrepareContext, PrepareError,
    Processor, RenderConfig, RenderMode,
};
use tutti_graph_transport::{SyncedTransport, TransportSource};
use tutti_param::Param;
use tutti_plugin::param::ParamId;
use tutti_plugin::{ProcessMode, PushErrorKind};
use tutti_plugin_types::Accepts;
use tutti_units::{Frame, Normalized};

use crate::block::{NodeBlock, PluginBlock};
use crate::events_in::KeptEvents;
use crate::hosting::{Hosting, InServer};
use crate::param::ParamControl;
use crate::params::ParamCells;
use crate::placeholder;
use crate::plugin::NodeVersion;
use crate::shared_plugin::{ActivatedPlugin, SharedPlugin};
use crate::song::transport_at;

/// How long a block of a server is waited for where the app says nothing.
fn default_block_timeout(config: &RenderConfig) -> Duration {
    if config.mode() == RenderMode::Offline {
        return Duration::from_secs(10);
    }
    let frames = config.max_block().samples().get();
    // A block is at most some thousands of frames, which `f64` has exactly.
    let block = Duration::from_secs_f64(frames as f64 / config.sample_rate().get());
    block.max(Duration::from_millis(5))
}

/// What one node of a plugin is made from: what may differ from one node to the next.
///
/// What is the plugin's own, such as its sample rate, is in [`HostedConfig`](crate::HostedConfig).
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use tutti_nodes_plugin::{PluginNodeConfig, TransportPublisher};
/// use tutti_nodes_plugin::tutti_param::{Param, ParamId};
///
/// fn config(transport: &TransportPublisher, recording: &Param<bool>) -> PluginNodeConfig {
///     PluginNodeConfig::new(transport)
///         .with_recording(recording)
///         .with_block_timeout(Duration::from_millis(5))
///         .with_control_input(ParamId::new(3)) // a control input for this knob
/// }
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct PluginNodeConfig {
    /// The song the plugin is told.
    pub transport: TransportSource,
    /// Whether you record, which the plugin is told. Give the same value to every plugin node:
    /// each keeps a clone, which shares it, so one write reaches every plugin.
    ///
    /// VST 3 (`ivstprocesscontext.h`) has `kPlaying` and `kRecording` as two bits, and CLAP
    /// (`events.h`) two transport flags: neither makes one depend on the other. So turn it off
    /// when your take ends, a stop included.
    pub recording: Param<bool>,
    /// How long the audio thread waits for a block of a plugin in a server. A plugin in your own
    /// process is called directly, and this says nothing about it.
    ///
    /// A block that is not there by then is silent and counted, and so are the next ones until
    /// the plugin is done with it. `None`, the default, is the length of the graph's largest block
    /// and at least 5 ms while playing, and 10 s for an offline render, which only a plugin that
    /// hangs runs out. While playing, a timeout well below the length of a block leaves the rest of
    /// the graph its time.
    ///
    /// A plugin that hangs makes the graph wait that long once, and its blocks are silent without
    /// a wait from then on. With small blocks that one wait is several blocks long (5 ms is nearly
    /// four blocks of 64 frames at 48 kHz), so that once everything the graph plays drops out.
    pub block_timeout: Option<Duration>,
    /// The parameters that get a control input, in the order of the inputs.
    ///
    /// Such a parameter is the value the app set plus the signal at the input, where 1 is the
    /// parameter's whole range. The signal is read every 16 frames. A CLAP parameter that can be
    /// modulated gets the signal as modulation: its value, and what the plugin shows and saves,
    /// stay the one set.
    pub control_inputs: Vec<ParamId>,
}

impl PluginNodeConfig {
    /// Creates the config of a node that follows `transport`, with no control input, not
    /// recording, and the [block timeout](Self::block_timeout) left to the graph.
    #[must_use]
    pub fn new(transport: impl Into<TransportSource>) -> Self {
        Self {
            transport: transport.into(),
            recording: Param::new(false),
            block_timeout: None,
            control_inputs: Vec::new(),
        }
    }

    /// Tells the plugin that you record while `recording` is on.
    #[must_use]
    pub fn with_recording(mut self, recording: &Param<bool>) -> Self {
        self.recording = recording.clone();
        self
    }

    /// Sets how long a block of a plugin in a server is waited for.
    #[must_use]
    pub fn with_block_timeout(mut self, timeout: Duration) -> Self {
        self.block_timeout = Some(timeout);
        self
    }

    /// Gives the parameter `id` a control input, after those it has.
    #[must_use]
    pub fn with_control_input(mut self, id: ParamId) -> Self {
        self.control_inputs.push(id);
        self
    }
}

/// A node that runs a plugin, made by [`HostedPlugin::node`](crate::HostedPlugin::node).
///
/// The plugin stays in its [`HostedPlugin`](crate::HostedPlugin): the node has the ports, and
/// borrows the plugin for each block.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio inputs | one for each audio input port of the plugin that is on, in the plugin's order |
/// | audio inputs after those | a mono control input for each of [`PluginNodeConfig::control_inputs`], in order |
/// | audio outputs | one for each audio output port that is on, in the plugin's order |
/// | event inputs and outputs | one for each event port of the plugin |
///
/// # Latency, tail and idle
///
/// The node has the latency the plugin had when the node was made. When that changes, or the
/// plugin's ports do, this node is silent from then on and
/// [`PluginEvent::NeedsNewNode`](crate::PluginEvent::NeedsNewNode) says so: make a new one.
///
/// A plugin that has nothing to do is not called until there is something for it: sound, an event,
/// a value or something the plugin asks for.
///
/// # What the plugin is told
///
/// The plugin is told the position, tempo and loop of the transport at the start of each block, and
/// whether you record ([`PluginNodeConfig::with_recording`]). A block with queued transport
/// changes inside is given to the plugin in one more call for each change, so it is told each on
/// its frame.
///
/// # Samples and failures
///
/// A block the plugin fails is silent, and counted in
/// [`PluginLosses::blocks`](crate::PluginLosses::blocks).
///
/// # The transport's rate
///
/// `prepare` refuses a transport that counts frames at another sample rate than the graph's
/// ([`TransportRateError`](crate::TransportRateError)). One published later is counted in
/// [`PluginLosses::transport`](crate::PluginLosses::transport) and not followed. While it is, the
/// plugin is told that the song is stopped at the place and tempo it was last told: its sound goes
/// on and its synced parts keep their time.
///
/// Each change queued on the transport
/// ([`Transport::next_change`](tutti_timeline::Transport::next_change)) is followed on its frame.
/// One published after the node rendered that frame is followed from the next one. The plugin is
/// not told the beats in between, and the change is counted in
/// [`PluginLosses::transport`](crate::PluginLosses::transport) as lost. So give
/// [`Machine::command`](tutti_timeline::Machine::command) the first frame no node has rendered: the
/// frames rendered, and the graph's output latency after them.
pub struct PluginNode<F: Float = f32, S: Hosting = InServer> {
    shared: Arc<SharedPlugin<S::Processor<F>>>,
    /// Keeps the plugin open while the node is there.
    plugin_keep_alive: Option<Arc<dyn Any + Send + Sync>>,
    config: PluginNodeConfig,
    /// The indices of the cells of `config.control_inputs`.
    controlled_cells: Box<[usize]>,
    /// The plugin as it was when the node was made.
    description: ActivatedPlugin,
    ports_and_latency_version: u32,
}

/// The reason a plugin cannot have a node as asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum NodeError {
    /// The plugin has no such parameter.
    #[error("the plugin has no parameter {0:?}")]
    NotAParameter(ParamId),
    /// The plugin does not let a host automate or modulate the parameter.
    #[error("the plugin takes no automation of parameter {id:?}: {kind:?}")]
    Refused {
        /// The parameter.
        id: ParamId,
        /// What the plugin says of it.
        kind: PushErrorKind,
    },
    /// The parameter is asked for two control inputs.
    #[error("parameter {0:?} is asked for two control inputs")]
    AlreadyAnInput(ParamId),
    /// A node has at most 64 audio inputs, those of the plugin included, and they are all taken.
    #[error("the node has no audio input left for parameter {0:?}")]
    NoAudioInputLeft(ParamId),
}

/// Why the graph's configuration is not the plugin's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
enum SetupError {
    #[error("the plugin was loaded for another sample rate than the graph's")]
    Rate,
    #[error("the graph's blocks are longer than the largest block the plugin was loaded for")]
    MaxBlock,
    #[error("only one of the graph and the plugin is offline")]
    Mode,
}

/// The indices of the cells of the parameters `ids`, each of which gets a control input after the
/// plugin's `audio_inputs`.
fn cells_with_inputs(
    cells: &ParamCells,
    accepts: Option<&Accepts>,
    audio_inputs: usize,
    ids: &[ParamId],
) -> Result<Box<[usize]>, NodeError> {
    let mut indices = Vec::with_capacity(ids.len());
    for &id in ids {
        let Some(index) = cells.find_index(id) else {
            return Err(NodeError::NotAParameter(id));
        };
        if indices.contains(&index) {
            return Err(NodeError::AlreadyAnInput(id));
        }
        if let Some(accepts) = accepts
            && let Err(kind) = accepts.check_automation(id)
            && accepts.check_modulation(id).is_err()
        {
            return Err(NodeError::Refused { id, kind });
        }
        if audio_inputs + indices.len() >= MAX_PORTS_PER_KIND {
            return Err(NodeError::NoAudioInputLeft(id));
        }
        indices.push(index);
    }
    Ok(indices.into())
}

fn active_inputs(description: &ActivatedPlugin) -> impl Iterator<Item = ChannelMap> {
    let layout = description.activation.layout();
    layout.inputs().iter().flatten().copied()
}

impl<F: Float, S: Hosting> PluginNode<F, S> {
    pub(crate) fn new(
        shared: &Arc<SharedPlugin<S::Processor<F>>>,
        plugin_keep_alive: Option<Arc<dyn Any + Send + Sync>>,
        config: PluginNodeConfig,
    ) -> Result<Self, NodeError> {
        let description = shared.description.lock().clone();
        let ports_and_latency_version = description.ports_and_latency_version;
        let audio_inputs = active_inputs(&description).count();
        let controlled = cells_with_inputs(
            &shared.cells,
            shared.placeholder.is_none().then_some(&description.accepts),
            audio_inputs,
            &config.control_inputs,
        )?;
        Ok(Self {
            shared: Arc::clone(shared),
            plugin_keep_alive,
            config,
            controlled_cells: controlled,
            description,
            ports_and_latency_version,
        })
    }

    /// Returns what this node is made for, as the plugin was when you built it. Read it before
    /// you add the node to a graph, and compare it with
    /// [`HostedPlugin::node_version`](crate::HostedPlugin::node_version) to see whether the node
    /// can still play the plugin.
    #[must_use]
    pub fn version(&self) -> NodeVersion {
        NodeVersion {
            instance: self.shared.instance_id,
            count: self.ports_and_latency_version,
        }
    }

    /// Returns the control input of the parameter `id`, to wire a signal to, or `None` if the
    /// node's config gives it none.
    #[must_use]
    pub fn control_input(&self, id: ParamId) -> Option<AudioInput> {
        let at = self
            .config
            .control_inputs
            .iter()
            .position(|&input| input == id)?;
        // The ports of a declaration are numbered as they are added.
        let mut ports = Declaration::new();
        for _ in 0..active_inputs(&self.description).count() + at {
            ports.audio_input(ChannelMap::MONO);
        }
        Some(ports.audio_input(ChannelMap::MONO))
    }

    fn check(&self, cx: &PrepareContext<'_>) -> Result<(), SetupError> {
        let (config, setup) = (cx.config(), &self.description.setup);
        if config.sample_rate() != setup.sample_rate {
            return Err(SetupError::Rate);
        }
        if config.max_block().get() > setup.max_block.get() {
            return Err(SetupError::MaxBlock);
        }
        if (config.mode() == RenderMode::Offline) != (setup.mode == ProcessMode::Offline) {
            return Err(SetupError::Mode);
        }
        Ok(())
    }
}

impl<F: Float, S: Hosting> fmt::Debug for PluginNode<F, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginNode")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl<F: Float, S: Hosting> Node<F> for PluginNode<F, S> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let shared = &self.shared;
        if shared.placeholder.is_some() {
            let inputs = self.controlled_cells.len();
            return Ok(placeholder::prepare(shared, &self.description, inputs));
        }
        self.check(cx).map_err(PrepareError::failed)?;
        let transport_losses = shared.counters.transport.clone();
        let mut transport = SyncedTransport::new(&self.config.transport, transport_losses, cx)
            .map_err(PrepareError::failed)?;
        let told = transport.read(Frame::ZERO..Frame::ZERO, |song| {
            song.map(|song| transport_at(song.at(Frame::ZERO), Frame::ZERO, false))
                .unwrap_or_default()
        });

        let ActivatedPlugin {
            activation,
            accepts,
            setup,
            ..
        } = &self.description;
        let mut ports = Ports::new();
        let audio_inputs: Box<[_]> = active_inputs(&self.description)
            .map(|map| ports.audio_input(map))
            .collect();
        let params = self
            .config
            .control_inputs
            .iter()
            .zip(&self.controlled_cells)
            .map(|(&id, &index)| {
                let control = Control::declare(
                    &mut ports,
                    shared.cells.cell(index),
                    Offset::Linear,
                    Normalized::MIN..=Normalized::MAX,
                );
                let modulatable = accepts.check_modulation(id).is_ok();
                ParamControl::new(id, modulatable, control)
            })
            .collect();
        let outputs = activation.layout().outputs().iter().flatten();
        let audio_outputs = outputs.map(|&map| ports.audio_output(map)).collect();

        // As the plugin's `PlayingPlugin` took its handles, so that they are the same ports.
        let event_inputs: Box<[_]> = accepts
            .event_inputs
            .iter()
            .map(|_| ports.event_input())
            .collect();
        let capacity = &setup.capacity;
        let rate = |events: u32| FixedRate::new(events).unwrap_or(FixedRate::MAX);
        let event_outputs: Box<[_]> = (0..activation.ports().event_outputs.len())
            .map(|_| ports.event_output(rate(capacity.out_events.get())))
            .collect();
        if !event_outputs.is_empty() {
            ports.set_final_call(rate(capacity.notes.get()));
        }
        ports.set_latency(activation.latency());
        ports.set_continuity(shared.continuity);
        ports.set_adoption_call();

        let recording = ports.choice(self.config.recording.clone());
        let notes = if event_outputs.is_empty() {
            0
        } else {
            usize::try_from(capacity.notes.get()).unwrap_or(usize::MAX)
        };
        let kept_events = KeptEvents::new(event_inputs.len());
        *shared.cells_with_inputs.lock() = self.controlled_cells.clone();
        shared.rights.add_node(self.ports_and_latency_version);
        let block = PluginBlock {
            shared: Arc::clone(shared),
            node_number: shared.next_node_number(),
            ports_and_latency_version: self.ports_and_latency_version,
            node: NodeBlock {
                limit: self
                    .config
                    .block_timeout
                    .unwrap_or_else(|| default_block_timeout(cx.config())),
                audio_inputs,
                audio_outputs,
                event_inputs,
                event_outputs,
                params,
                transport,
                told,
                recording,
            },
            tail: PublishedValueReader::new(&shared.tail_publisher.lock(), cx),
            controlled_cells: self.controlled_cells.clone(),
            sounding_notes: Vec::with_capacity(notes),
            written_indices: Vec::with_capacity(shared.cells.len()),
            has_run_plugin: false,
            key: cx.key(),
            is_told_silenced: false,
            kept_events,
            is_offline: cx.config().mode() == RenderMode::Offline,
            is_counted: true,
            _plugin_keep_alive: self.plugin_keep_alive.clone(),
        };
        Ok(ports.finish(block))
    }
}

#[cfg(test)]
mod tests {
    use tutti_plugin_types::{ParamAccepts, ParamFlags, ParamInfo, ParamRange};

    use super::*;
    use crate::params::WriteRoute;

    #[test]
    fn a_control_past_the_inputs_a_node_can_have_is_refused() {
        let id = |raw: usize| ParamId::new(raw as u32);
        let ids: Vec<_> = (0..=MAX_PORTS_PER_KIND).map(id).collect();
        let range = ParamRange::new(0.0..=1.0).expect("a range");
        let infos: Vec<_> = ids
            .iter()
            .map(|&id| ParamInfo::new(id, "knob", Vec::new(), range, 0.0, ParamFlags::AUTOMATABLE))
            .collect::<Result<_, _>>()
            .expect("parameters");
        let cells = infos.iter();
        let cells = cells.map(|info| (info, Normalized::MIN, WriteRoute::IntoBlock));
        let cells = ParamCells::new(cells.collect());
        let accepts = Accepts {
            params: ids
                .iter()
                .map(|&id| ParamAccepts::new(id, ParamFlags::AUTOMATABLE))
                .collect(),
            ..Accepts::default()
        };
        let all_but_one = &ids[..MAX_PORTS_PER_KIND];
        let taken =
            cells_with_inputs(&cells, Some(&accepts), 0, all_but_one).expect("there is room");
        assert_eq!(taken.len(), MAX_PORTS_PER_KIND);
        let refused = cells_with_inputs(&cells, Some(&accepts), 0, &ids);
        let last = id(MAX_PORTS_PER_KIND);
        assert_eq!(refused, Err(NodeError::NoAudioInputLeft(last)));
        // The plugin's own inputs count.
        let refused = cells_with_inputs(&cells, Some(&accepts), 1, all_but_one);
        let last = id(MAX_PORTS_PER_KIND - 1);
        assert_eq!(refused, Err(NodeError::NoAudioInputLeft(last)));
    }
}
