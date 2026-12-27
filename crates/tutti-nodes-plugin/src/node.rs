//! [`PluginNode`]: what the app adds to the graph.

use std::time::Duration;

use arc_lend::Publisher;
use thiserror::Error;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_graph_node::{
    AudioInput, Declaration, FixedRate, MAX_PORTS_PER_KIND, Node, PrepareContext, PrepareError,
    Processor, RenderMode,
};
use tutti_midi_receiver::ChannelSettings;
use tutti_nodes_control::{Control, Ports, Published, SyncedTransport, TransportSource};
use tutti_param::Param;
use tutti_plugin::param::ParamId;
use tutti_plugin::{
    Accepts, Activation, Format, Output, ProcessMode, PushErrorKind, Setup, in_process, server,
};
use tutti_rt_slot::{SlotReceiver, slot};
use tutti_ump::function_block::GroupsSpanned;
use tutti_units::{Frame, Normalized, Semitones};

use crate::block::{NodeBlock, PlayingPlugin, PluginBlock, Seen};
use crate::controls::{PluginControls, PluginCounters, PluginReadings};
use crate::events_in::EventsIn;
use crate::events_out::EventsOut;
use crate::hosted::Hosted;
use crate::param::ParamControl;
use crate::rest::Rest;
use crate::song::transport_at;

/// A node that runs a CLAP or VST 3 plugin or, on macOS, an Audio Unit.
///
/// `P` is the plugin's *processor*, the part that makes its audio: [`in_process::Processor`] for a
/// plugin in your program ([`new`](Self::new)), or [`server::Processor`] for one in another process
/// ([`in_server`](Self::in_server)). Both make the same node.
///
/// # Examples
///
/// Make a node, and set it up before it goes into the graph:
///
/// ```no_run
/// use tutti_nodes_plugin::tutti_plugin::Setup;
/// use tutti_nodes_plugin::tutti_plugin::in_process::{Controller, Processor};
/// use tutti_nodes_plugin::tutti_plugin::param::Param;
/// use tutti_nodes_plugin::tutti_plugin::ump::function_block::GroupsSpanned;
/// use tutti_nodes_plugin::tutti_timeline::Transport;
/// use tutti_nodes_plugin::{PluginControls, PluginNode, TransportPublisher};
/// use tutti_units::Semitones;
///
/// fn make(
///     processor: Processor<f32>,
///     controller: &Controller,
///     setup: &Setup,
///     transport: &TransportPublisher,
///     recording: &Param<bool>, // one value for all your plugin nodes
/// ) -> (PluginNode<Processor<f32>>, PluginControls<Processor<f32>>) {
///     let (node, controls) = PluginNode::new(processor, controller, setup, transport);
///     let node = node
///         .with_recording(recording)
///         .with_groups(GroupsSpanned::MIN)
///         .with_bend_range(Semitones::new(12.0));
///     (node, controls)
/// }
/// ```
///
/// The [crate page](crate#examples) loads a plugin and wires the node.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio inputs | one for each audio input port that is on in the [`Setup`]'s layout, in the plugin's order |
/// | audio inputs after those | a mono control input for each [`add_control`](Self::add_control) |
/// | audio outputs | one for each audio output port that is on, in the plugin's order |
/// | event inputs and outputs | one for each event port of the plugin |
///
/// # Latency, tail and idle
///
/// The node has the latency the plugin gave when it was activated. When a plugin's latency changes
/// it asks for a restart: activate it again and add a new node.
///
/// A plugin that has nothing to do is not called until there is something for it: sound, an event,
/// a value or a notice.
///
/// # What the plugin is told
///
/// The plugin is told the position, tempo and loop of the transport at the start of each block, and
/// whether you record ([`with_recording`](Self::with_recording)). A block with queued transport
/// changes inside is given to the plugin in one more call for each change, so it is told each on
/// its frame.
///
/// # Samples and failures
///
/// An Audio Unit takes 32-bit samples only, so it runs in a graph of `f32`. A block the plugin
/// fails is silent, and counted in [`PluginReadings::blocks_lost`].
///
/// # The transport's rate
///
/// `prepare` refuses a transport that counts frames at another sample rate than the graph's
/// ([`TransportRateError`](crate::TransportRateError)). One published later is counted in
/// [`transport_losses`](PluginReadings::transport_losses) and not followed. While it is, the plugin
/// is told that the song is stopped at the place and tempo it was last told: its sound goes on and
/// its synced parts keep their time.
///
/// Each change queued on the transport
/// ([`Transport::next_change`](tutti_timeline::Transport::next_change)) is followed on its frame.
/// One published after the node rendered that frame is followed from the next one. The plugin is
/// not told the beats in between, and the change is counted in
/// [`transport_losses`](PluginReadings::transport_losses) as lost. So give
/// [`Machine::command`](tutti_timeline::Machine::command) the first frame no node has rendered: the
/// frames rendered, and the graph's output latency after them.
#[derive(Debug)]
pub struct PluginNode<P> {
    /// Taken by the first `prepare`.
    processor: Option<SlotReceiver<P>>,
    /// Read only for a plugin in a server.
    limit: Duration,
    format: Format,
    accepts: Accepts,
    activation: Activation,
    setup: Setup,
    transport: TransportSource,
    recording: Param<bool>,
    notices: Publisher<tutti_units::Tail>,
    counters: PluginCounters,
    params: Vec<(ParamId, Param<Normalized>)>,
    groups: GroupsSpanned,
    bend_range: Semitones,
}

/// The reason a parameter cannot have a control input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum AddControlError {
    /// The plugin has no such parameter, or does not let a host automate or modulate it.
    #[error("the plugin takes no automation of parameter {id:?}: {kind:?}")]
    Refused {
        /// The parameter.
        id: ParamId,
        /// What the plugin says of it.
        kind: PushErrorKind,
    },
    /// The parameter has a control input already.
    #[error("parameter {0:?} has a control input already")]
    Twice(ParamId),
    /// The node has as many audio inputs as a node can have: 64, those of the plugin included.
    #[error("the node has no audio input left for parameter {0:?}")]
    NoInputLeft(ParamId),
}

/// Why the graph's configuration is not the plugin's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
enum SetupError {
    #[error("the plugin was activated for another sample rate than the graph's")]
    Rate,
    #[error("the graph's blocks are longer than the largest block the plugin was activated for")]
    MaxBlock,
    #[error("only one of the graph and the plugin is offline")]
    Mode,
    #[error("the plugin's processor is in a node that was prepared before")]
    Taken,
}

impl<F: Float> PluginNode<in_process::Processor<F>> {
    /// Creates a node for a plugin in your own process, and the controls you keep.
    ///
    /// `controller` is what activating the plugin gave with `processor`, and `setup` is what you
    /// activated it with.
    ///
    /// A plugin cannot make audio on the thread that loaded it. So render the graph on another
    /// thread, also when you export a song.
    ///
    /// # Examples
    ///
    /// See the [crate page](crate#examples).
    #[must_use]
    pub fn new(
        processor: in_process::Processor<F>,
        controller: &in_process::Controller,
        setup: &Setup,
        transport: impl Into<TransportSource>,
    ) -> (Self, PluginControls<in_process::Processor<F>>) {
        let accepts = processor.accepts().clone();
        let format = controller.plugin_id().format();
        let activation = controller.activation().clone();
        Self::build(
            processor,
            accepts,
            format,
            activation,
            setup,
            transport,
            Duration::ZERO,
        )
    }
}

impl<F: Float> PluginNode<server::Processor<F>> {
    /// Creates a node for a plugin in a [`Server`](server::Server), and the controls you keep.
    ///
    /// The audio thread waits for the plugin's block, `limit` at most. A block that is not there by
    /// then is silent and counted in [`PluginReadings::blocks_lost`], and so are the next ones
    /// until the plugin is done with it.
    ///
    /// While playing, choose a `limit` well below the length of a block: the rest of the graph
    /// needs time too. Several servers one after another can each take their limit. To export a
    /// song, choose one that only a plugin that hangs runs out, such as ten seconds.
    ///
    /// # Examples
    ///
    /// Give a plugin in a server half of each block to answer:
    ///
    /// ```no_run
    /// use std::time::Duration;
    /// use tutti_nodes_plugin::tutti_plugin::Setup;
    /// use tutti_nodes_plugin::tutti_plugin::server::{Controller, Processor};
    /// use tutti_nodes_plugin::tutti_timeline::Transport;
    /// use tutti_nodes_plugin::{PluginControls, PluginNode, TransportPublisher};
    ///
    /// fn make(
    ///     processor: Processor<f32>,
    ///     controller: &Controller,
    ///     setup: &Setup,
    ///     transport: &TransportPublisher,
    /// ) -> (PluginNode<Processor<f32>>, PluginControls<Processor<f32>>) {
    ///     // A block of 512 frames at 48 kHz lasts about 10.7 ms.
    ///     let limit = Duration::from_millis(5);
    ///     PluginNode::in_server(processor, controller, setup, transport, limit)
    /// }
    /// ```
    #[must_use]
    pub fn in_server(
        processor: server::Processor<F>,
        controller: &server::Controller,
        setup: &Setup,
        transport: impl Into<TransportSource>,
        limit: Duration,
    ) -> (Self, PluginControls<server::Processor<F>>) {
        let accepts = processor.accepts().clone();
        let format = controller.plugin_id().format();
        let activation = controller.activation().clone();
        Self::build(
            processor, accepts, format, activation, setup, transport, limit,
        )
    }
}

impl<P: Send> PluginNode<P> {
    fn build(
        processor: P,
        accepts: Accepts,
        format: Format,
        activation: Activation,
        setup: &Setup,
        transport: impl Into<TransportSource>,
        limit: Duration,
    ) -> (Self, PluginControls<P>) {
        let (mut sender, receiver) = slot();
        let sent = sender.send(processor);
        debug_assert!(sent.is_ok(), "a new slot is empty");
        let notices = Publisher::new(activation.tail());
        let (counters, readings) = PluginReadings::new();
        let controls = PluginControls::new(sender, notices.clone(), activation.tail(), readings);
        let node = Self {
            processor: Some(receiver),
            limit,
            format,
            accepts,
            activation,
            setup: setup.clone(),
            transport: transport.into(),
            recording: Param::new(false),
            notices,
            counters,
            params: Vec::new(),
            groups: GroupsSpanned::MIN,
            bend_range: ChannelSettings::DEFAULT.per_note_pitch_bend_sensitivity(),
        };
        (node, controls)
    }
}

impl<P> PluginNode<P> {
    /// Gives a parameter of the plugin a value you write and a control input, and returns the
    /// input's port.
    ///
    /// A *parameter* is one knob of the plugin. It becomes `value` plus the signal at the input,
    /// where 1 is the parameter's whole range. With nothing connected it is `value`. The signal is
    /// read every 16 frames.
    ///
    /// From then on write `value` to change the parameter, not `Controller::set`. Start with the
    /// parameter's current value: the plugin is given `value` in the first block. If your user
    /// moves the parameter in the plugin's window, or the plugin loads a preset, the plugin's own
    /// value changes and `value` does not, so store the new one.
    ///
    /// A CLAP parameter that can be modulated gets the signal as modulation: its value, and what
    /// the plugin shows and saves, stay `value`.
    ///
    /// Give each parameter a `value` of its own. The label of the input, by which
    /// [`control_label`](tutti_nodes_control::control_label) finds it, is that of `value`, and only
    /// the first of two inputs with one label is found.
    ///
    /// # Errors
    ///
    /// Returns [`AddControlError`] if the plugin does not let the parameter be automated or
    /// modulated, if the parameter has a control input already, or if the node has no input left.
    /// The node is then as it was.
    ///
    /// # Examples
    ///
    /// See the [crate page](crate#examples).
    pub fn add_control(
        &mut self,
        id: ParamId,
        value: &Param<Normalized>,
    ) -> Result<AudioInput, AddControlError> {
        if self.params.iter().any(|&(added, _)| added == id) {
            return Err(AddControlError::Twice(id));
        }
        let automation = self.accepts.check_automation(id);
        if let Err(kind) = automation
            && self.accepts.check_modulation(id).is_err()
        {
            return Err(AddControlError::Refused { id, kind });
        }
        if self.active_inputs().count() + self.params.len() >= MAX_PORTS_PER_KIND {
            return Err(AddControlError::NoInputLeft(id));
        }
        self.params.push((id, value.clone()));
        // The port `prepare` declares for it: the ports of a declaration are numbered as they are added.
        let mut ports = Declaration::new();
        for _ in 1..self.active_inputs().count() + self.params.len() {
            ports.audio_input(ChannelMap::MONO);
        }
        Ok(ports.audio_input(ChannelMap::MONO))
    }

    /// Tells the plugin that you record while `recording` is on.
    ///
    /// Without this the plugin is told you do not. Give the same value to every plugin node: each
    /// keeps a clone, which shares it, so one write reaches every plugin. A write is taken at the
    /// start of the next block and calls a plugin that rests. A node made while it is on reads on.
    ///
    /// The plugin is told what the value says whether the song plays or not. So turn it off when
    /// your take ends, a stop included.
    ///
    /// # Examples
    ///
    /// See the [type's example](PluginNode#examples).
    ///
    /// # Specification
    ///
    /// VST 3 (`ivstprocesscontext.h`) has `kPlaying`, "currently playing", and `kRecording`,
    /// "currently recording", as two bits of `ProcessContext::state`. CLAP (`events.h`) has
    /// `CLAP_TRANSPORT_IS_PLAYING` and `CLAP_TRANSPORT_IS_RECORDING` as two of
    /// `clap_transport_flags`. Neither header makes one depend on the other.
    #[must_use]
    pub fn with_recording(mut self, recording: &Param<bool>) -> Self {
        self.recording = recording.clone();
        self
    }

    /// Takes MIDI from the first `groups` groups of each event input.
    ///
    /// MIDI 2.0 has 16 *groups* of 16 channels each. The default is the first group alone. A plugin
    /// has no groups: channel 1 of each group is channel 1 of the plugin. Messages of other groups
    /// are counted in [`PluginReadings::unsupported`]. Each group takes a few hundred KiB.
    ///
    /// # Examples
    ///
    /// See the [type's example](PluginNode#examples).
    #[must_use]
    pub fn with_groups(mut self, groups: GroupsSpanned) -> Self {
        self.groups = groups;
        self
    }

    /// Sets how far a full per-note pitch bend moves a note, until a message sets it.
    ///
    /// The default is 48 semitones.
    ///
    /// # Examples
    ///
    /// See the [type's example](PluginNode#examples).
    #[must_use]
    pub fn with_bend_range(mut self, range: Semitones) -> Self {
        self.bend_range = range;
        self
    }

    fn active_inputs(&self) -> impl Iterator<Item = ChannelMap> {
        self.activation.layout().inputs().iter().flatten().copied()
    }

    fn check(&self, cx: &PrepareContext<'_>) -> Result<(), SetupError> {
        let config = cx.config();
        if config.sample_rate() != self.setup.sample_rate {
            return Err(SetupError::Rate);
        }
        if config.max_block().get() > self.setup.max_block.get() {
            return Err(SetupError::MaxBlock);
        }
        if (config.mode() == RenderMode::Offline) != (self.setup.mode == ProcessMode::Offline) {
            return Err(SetupError::Mode);
        }
        Ok(())
    }
}

impl<F: Float, P: Hosted<F>> Node<F> for PluginNode<P> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        self.check(cx).map_err(PrepareError::failed)?;
        // Before the processor is taken: a refusal leaves the node to be prepared again.
        let transport_losses = self.counters.transport_losses.clone();
        let mut transport = SyncedTransport::new(&self.transport, transport_losses, cx)
            .map_err(PrepareError::failed)?;
        let told = transport.read(Frame::ZERO..Frame::ZERO, |song| {
            song.map(|song| transport_at(song.at(Frame::ZERO), Frame::ZERO, false))
                .unwrap_or_default()
        });
        let processor = self
            .processor
            .take()
            .ok_or_else(|| PrepareError::failed(SetupError::Taken))?;

        let mut ports = Ports::new();
        let audio_inputs = self
            .active_inputs()
            .map(|map| ports.audio_input(map))
            .collect::<Vec<_>>();
        let params = self
            .params
            .iter()
            .map(|(id, value)| {
                let control = Control::declare(
                    &mut ports,
                    value.clone(),
                    Offset::Linear,
                    Normalized::MIN..=Normalized::MAX,
                );
                let modulatable = self.accepts.check_modulation(*id).is_ok();
                ParamControl::new(*id, modulatable, control)
            })
            .collect();
        let outputs = self.activation.layout().outputs().iter().flatten();
        let audio_outputs = outputs
            .map(|&map| ports.audio_output(map))
            .collect::<Vec<_>>();

        let events_in = EventsIn::new(&mut ports, &self.accepts, self.groups, self.bend_range);
        let capacity = &self.setup.capacity;
        let rate = |events: u32| FixedRate::new(events).unwrap_or(FixedRate::MAX);
        let event_outputs = (0..self.activation.ports().event_outputs.len())
            .map(|_| ports.event_output(rate(capacity.out_events.get())))
            .collect::<Vec<_>>();
        if !event_outputs.is_empty() {
            ports.set_final_call(rate(capacity.notes.get()));
        }
        ports.set_latency(self.activation.latency());

        let recording = ports.choice(self.recording.clone());
        let has_audio_input = !audio_inputs.is_empty();
        let has_event_output = !event_outputs.is_empty();
        let block = PluginBlock {
            plugin: processor,
            node: NodeBlock {
                limit: self.limit,
                audio_inputs: audio_inputs.into(),
                audio_outputs: audio_outputs.into(),
                params,
                transport,
                recording,
            },
            playing: PlayingPlugin {
                events_in,
                events_out: EventsOut::new(event_outputs.into(), capacity),
                output: Output::new(capacity),
                told,
                steady_time: Frame::ZERO,
                rest: Rest::new(
                    self.format,
                    has_audio_input,
                    has_event_output,
                    self.activation.tail(),
                ),
                counters: self.counters.clone(),
                seen: Seen::default(),
            },
            tail: Published::new(&self.notices, cx),
        };
        Ok(ports.finish(block))
    }
}

#[cfg(test)]
mod tests {
    use tutti_buffers::MaxBlock;
    use tutti_plugin::{Layout, ParamAccepts, ParamFlags, Ports as PluginPorts};
    use tutti_units::{Latency, SampleRate, Tail};

    use super::*;

    #[test]
    fn a_control_past_the_inputs_a_node_can_have_is_refused() {
        let ports = PluginPorts::default();
        let layout = Layout::default_for(&ports);
        let setup = Setup::new(SampleRate::HZ_48000, MaxBlock::MAX, layout.clone());
        let activation = Activation::new(
            Latency::ZERO,
            Tail::Finite(tutti_units::Samples::ZERO),
            ports,
            layout,
        )
        .expect("no ports");
        let id = |raw: usize| ParamId::new(raw as u32);
        let accepts = Accepts {
            params: (0..=MAX_PORTS_PER_KIND)
                .map(|raw| ParamAccepts::new(id(raw), ParamFlags::AUTOMATABLE))
                .collect(),
            ..Accepts::default()
        };
        let transport = Publisher::new(tutti_nodes_contract::song::Song::Stopped.transport());
        let limit = Duration::ZERO;
        let (mut node, _controls) = PluginNode::build(
            (),
            accepts,
            Format::Clap,
            activation,
            &setup,
            &transport,
            limit,
        );
        let value = Param::new(Normalized::MIN);
        for raw in 0..MAX_PORTS_PER_KIND {
            node.add_control(id(raw), &value).expect("there is room");
        }
        let last = id(MAX_PORTS_PER_KIND);
        let refused = node.add_control(last, &value);
        assert_eq!(refused, Err(AddControlError::NoInputLeft(last)));
    }
}
