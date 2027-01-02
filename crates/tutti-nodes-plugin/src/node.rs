//! [`PluginNode`]: what the app adds to the graph.

use std::fmt;
use std::time::Duration;

use thiserror::Error;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_controls::{Control, Handoff, LinearLaw, Ports};
use tutti_graph_node::{
    AudioInput, Continuity, Declaration, FixedRate, MAX_PORTS_PER_KIND, Node, PrepareContext,
    PrepareError, Processor, RenderMode,
};
use tutti_graph_transport::{SyncedTransport, TransportSource};
use tutti_param::{Controls, Param};
use tutti_plugin_slot::{Epoch, Instance, PluginSlot, SlotParams, SlotProcessor};
use tutti_plugin_types::{Accepts, Activation, Output, ParamId, ProcessMode, PushErrorKind, Setup};
use tutti_ump::function_block::GroupsSpanned;
use tutti_ump::sender::Record;
use tutti_units::{Frame, Losses, Normalized, Semitones};

use crate::block::{NodeBlock, PluginBlock};
use crate::dry::DrySignal;
use crate::knobs::KnobInput;
use crate::losses::{LossWriters, PluginNodeLosses};
use crate::record::{NoteRecord, PlayingRecord, RecordHandover, new_playing_record};
use crate::rest::Rest;
use crate::song::transport_at;

/// What a node is made from.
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
///         .with_block_limit(Duration::from_millis(5))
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
    /// A block that is not there by then is silent and counted, and so is the rest of that block of
    /// the graph: a block is counted once, and the plugin gets its events later. While playing,
    /// choose a limit well below the length of a block: the rest of the graph needs time too. To
    /// export a song, choose one that only a plugin that hangs runs out, such as ten seconds.
    pub block_limit: Duration,
    /// The parameters that get a control input, in the order of the inputs. Each has to be one
    /// that can be automated or modulated, and the node has at most 64 audio inputs, the plugin's
    /// own among them: [`PluginNode::new`] refuses any other.
    ///
    /// Such a parameter is its knob plus the signal at the input, where 1 is the parameter's
    /// whole range. The signal is read every 16 frames. A CLAP parameter that can be modulated
    /// gets the signal as modulation: its value, and what the plugin shows and saves, stay the
    /// knob's. Any other one is [driven](tutti_plugin_slot::PluginSlot::set_driven): the node
    /// names these in the slot, in place of what you named.
    ///
    /// A slot made from a saved one does not know what its plugin takes until the plugin is
    /// there, and a node made then has every control input driven. The plugin's arrival puts
    /// that node [out of date](PluginNodeControls::node_epoch).
    pub control_inputs: Vec<ParamId>,
    /// The groups of each event input that are the plugin's.
    ///
    /// MIDI 2.0 has 16 *groups* of 16 channels each. The default is the first group alone. A
    /// plugin has no groups: channel 1 of each group is channel 1 of the plugin. Messages of
    /// other groups are counted in [`PluginNodeLosses::unsupported`]. Each group takes a few
    /// hundred KiB.
    pub groups: GroupsSpanned,
    /// How far a full per-note pitch bend moves a note, until a message sets it. The default is
    /// 48 semitones.
    pub bend_range: Semitones,
    continuation: Option<NodeContinuation>,
}

impl PluginNodeConfig {
    /// Creates the config of a node that follows `transport`, with no control input, not
    /// recording, and half a second for a block of a server.
    #[must_use]
    pub fn new(transport: impl Into<TransportSource>) -> Self {
        Self {
            transport: transport.into(),
            recording: Param::new(false),
            block_limit: Duration::from_millis(500),
            control_inputs: Vec::new(),
            groups: GroupsSpanned::MIN,
            bend_range: tutti_midi_receiver::ChannelSettings::DEFAULT
                .per_note_pitch_bend_sensitivity(),
            continuation: None,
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
    pub fn with_block_limit(mut self, limit: Duration) -> Self {
        self.block_limit = limit;
        self
    }

    /// Gives the parameter `id` a control input, after those it has.
    #[must_use]
    pub fn with_control_input(mut self, id: ParamId) -> Self {
        self.control_inputs.push(id);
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

    /// Makes the node go on from the one `controls` came with, of the same slot: add it under
    /// that one's key, and the notes on the way go on. Its counts go on too.
    ///
    /// The new node has its own groups and bend range. Where they differ from the old one's, the
    /// notes and pedals of the event inputs are ended at its first block.
    ///
    /// Without this the graph ends the old node's notes, and the new one starts with none.
    #[must_use]
    pub fn continuing(mut self, controls: &PluginNodeControls) -> Self {
        self.continuation = Some(controls.continuation.clone());
        self
    }
}

/// What a node leaves to the one that goes on from it.
#[derive(Clone, Debug)]
struct NodeContinuation {
    continuity: Continuity,
    record: PlayingRecord,
    writers: LossWriters,
    losses: PluginNodeLosses,
}

impl NodeContinuation {
    fn new() -> Self {
        let (writers, losses) = PluginNodeLosses::new();
        Self {
            continuity: Continuity::new(),
            record: new_playing_record(),
            writers,
            losses,
        }
    }
}

/// The controls of a [`PluginNode`]: the plugin's knobs and the node's counts.
#[derive(Clone, Debug, Controls)]
#[non_exhaustive]
pub struct PluginNodeControls {
    /// The plugin's parameters, which are the slot's: turn them here or there.
    pub params: SlotParams,
    /// What was lost.
    #[controls(skip)]
    pub losses: PluginNodeLosses,
    #[controls(skip)]
    continuation: NodeContinuation,
    #[controls(skip)]
    node_epoch: Epoch,
}

impl PluginNodeControls {
    /// Returns the slot's [`node_epoch`](PluginSlot::node_epoch) as it was when this node was
    /// made. Once the slot's is another, this node no longer fits it: make the next one with
    /// [`PluginNodeConfig::continuing`].
    #[must_use]
    pub fn node_epoch(&self) -> Epoch {
        self.node_epoch
    }
}

/// The reason a slot cannot have a node as asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum PluginNodeError {
    /// The slot has had no plugin and no saved one, so the node's ports are not known.
    #[error("the slot has had no plugin, so its ports are not known")]
    NoPorts,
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

/// Why the graph's configuration is not the slot's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
enum SetupError {
    #[error("the slot is set up for another sample rate than the graph's")]
    Rate,
    #[error("only one of the graph and the slot is offline")]
    Mode,
}

/// A node that plays the plugin of a [`PluginSlot`].
///
/// The plugin is the slot's: it is loaded, saved, replaced and restarted there. The node has the
/// ports the slot had when the node was made.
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
/// # When to make a new node
///
/// When [`PluginNodeControls::node_epoch`] is no longer the slot's
/// [`node_epoch`](PluginSlot::node_epoch): the slot needs another processor, its parameters or
/// its latency are others, or a slot made from what was saved got its first plugin. Look once you
/// have taken the slot's events
/// ([`PluginSlot::try_next_event`](tutti_plugin_slot::PluginSlot::try_next_event)), then make one
/// with [`PluginNodeConfig::continuing`] and add it under the same key.
///
/// Make a new node too after you [configure](PluginSlot::configure) the slot for another sample
/// rate, or for offline or live use. The node epoch does not show that, and the node made before
/// refuses to be prepared.
///
/// # Resting and waking
///
/// A node whose plugin has nothing to do is skipped by the graph. Events, sound and a turned knob
/// wake it by themselves. A plugin that asks for a block (CLAP's `request_process`) or says its
/// tail is another wakes it only once the app has taken the slot's events
/// ([`PluginSlot::try_next_event`](tutti_plugin_slot::PluginSlot::try_next_event)): take them
/// often.
///
/// # Where there is no plugin
///
/// An effect passes its input on, late by the node's latency, and an instrument is silent. Each
/// fades in and out. With an empty slot, or one this node no longer plays for, the events of such
/// frames are dropped and counted. While the slot is only busy, as while it takes another
/// instance in or a server has not caught up, they are held for the plugin's next block. Those
/// held are lost, and counted in [`PluginNodeLosses::input`], if its notes are ended before that
/// block comes, as when another instance takes the place, or if another node is made to play the
/// plugin first: the plugin is then put at rest.
///
/// # What the plugin is told
///
/// The position, tempo and loop of the transport, and whether you record
/// ([`PluginNodeConfig::with_recording`]). A block with queued transport changes inside is given
/// to the plugin in one more call for each change, so it is told each on its frame. A block longer
/// than the plugin's largest is split too.
///
/// # The transport's rate
///
/// `prepare` refuses a transport that counts frames at another sample rate than the graph's. One
/// published later is counted in [`PluginNodeLosses::transport`] and not followed: the plugin is
/// told that the song is stopped where it was.
pub struct PluginNode<P: Instance, F: Float = f32> {
    processor: Handoff<SlotProcessor<P, F>>,
    config: PluginNodeConfig,
    activation: Activation,
    setup: Setup,
    /// The parameters of the control inputs, and their knobs.
    knobs: Box<[(ParamId, Param<Normalized>)]>,
    continuation: NodeContinuation,
}

fn active_inputs(activation: &Activation) -> impl Iterator<Item = ChannelMap> {
    activation.layout().inputs().iter().flatten().copied()
}

/// Checks the parameters asked for a control input, of a node with `audio_inputs` audio inputs of
/// the plugin's, and returns those whose value the signal drives: the plugin cannot modulate them.
fn check_control_inputs(
    ids: &[ParamId],
    audio_inputs: usize,
    has_param: impl Fn(ParamId) -> bool,
    accepts: Option<&Accepts>,
) -> Result<Vec<ParamId>, PluginNodeError> {
    let mut driven = Vec::new();
    for (before, &id) in ids.iter().enumerate() {
        if !has_param(id) {
            return Err(PluginNodeError::NotAParameter(id));
        }
        if ids[..before].contains(&id) {
            return Err(PluginNodeError::AlreadyAnInput(id));
        }
        let is_modulated = accepts.is_some_and(|all| all.check_modulation(id).is_ok());
        if let Some(accepts) = accepts
            && let Err(kind) = accepts.check_automation(id)
            && !is_modulated
        {
            return Err(PluginNodeError::Refused { id, kind });
        }
        if audio_inputs + before >= MAX_PORTS_PER_KIND {
            return Err(PluginNodeError::NoAudioInputLeft(id));
        }
        if !is_modulated {
            driven.push(id);
        }
    }
    Ok(driven)
}

impl<P: Instance, F: Float> PluginNode<P, F> {
    /// Creates a node for the plugin of `slot`, and its controls.
    ///
    /// # Errors
    ///
    /// See [`PluginNodeError`].
    pub fn new(
        slot: &mut PluginSlot<P, F>,
        config: PluginNodeConfig,
    ) -> Result<(Self, PluginNodeControls), PluginNodeError> {
        let activation = slot.activation().ok_or(PluginNodeError::NoPorts)?.clone();
        let audio_inputs = active_inputs(&activation).count();
        let params = slot.params();
        let driven = check_control_inputs(
            &config.control_inputs,
            audio_inputs,
            |id| params.param(id).is_some(),
            slot.accepts(),
        )?;
        let knobs: Vec<(ParamId, Param<Normalized>)> = config
            .control_inputs
            .iter()
            .filter_map(|&id| Some((id, params.param(id)?)))
            .collect();
        slot.set_driven(&driven);
        let continuation = config
            .continuation
            .clone()
            .unwrap_or_else(NodeContinuation::new);
        let controls = PluginNodeControls {
            params: slot.params().clone(),
            losses: continuation.losses.clone(),
            continuation: continuation.clone(),
            node_epoch: slot.node_epoch(),
        };
        let node = Self {
            processor: Handoff::new(slot.processor()),
            setup: slot.setup().clone(),
            config,
            activation,
            knobs: knobs.into(),
            continuation,
        };
        Ok((node, controls))
    }

    /// Returns the control input of the parameter `id`, to wire a signal to, or `None` if the
    /// node's config gives it none.
    #[must_use]
    pub fn control_input(&self, id: ParamId) -> Option<AudioInput> {
        let at = self.knobs.iter().position(|&(input, _)| input == id)?;
        // The ports of a declaration are numbered as they are added.
        let mut ports = Declaration::new();
        for _ in 0..active_inputs(&self.activation).count() + at {
            ports.audio_input(ChannelMap::MONO);
        }
        Some(ports.audio_input(ChannelMap::MONO))
    }

    fn check(&self, cx: &PrepareContext<'_>) -> Result<(), SetupError> {
        let (config, setup) = (cx.config(), &self.setup);
        if config.sample_rate() != setup.sample_rate {
            return Err(SetupError::Rate);
        }
        if (config.mode() == RenderMode::Offline) != (setup.mode == ProcessMode::Offline) {
            return Err(SetupError::Mode);
        }
        Ok(())
    }
}

impl<P: Instance, F: Float> fmt::Debug for PluginNode<P, F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginNode")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl<P: Instance, F: Float> Node<F> for PluginNode<P, F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        self.check(cx).map_err(PrepareError::failed)?;
        let transport_losses = self.continuation.writers.transport.clone();
        let mut transport = SyncedTransport::new(&self.config.transport, transport_losses, cx)
            .map_err(PrepareError::failed)?;
        let last_transport = transport.read(Frame::ZERO..Frame::ZERO, |song| {
            song.map(|song| transport_at(song.at(Frame::ZERO), Frame::ZERO, false))
                .unwrap_or_default()
        });

        let mut ports = Ports::new();
        let audio_inputs: Box<[_]> = active_inputs(&self.activation)
            .map(|map| ports.audio_input(map))
            .collect();
        let knobs: Box<[_]> = self
            .knobs
            .iter()
            .map(|(id, knob)| {
                let control = Control::declare(
                    &mut ports,
                    knob.clone(),
                    LinearLaw,
                    Normalized::MIN..=Normalized::MAX,
                );
                KnobInput::new(*id, control)
            })
            .collect();
        let layout = self.activation.layout();
        let output_maps = layout.outputs().iter().flatten().copied();
        let audio_outputs: Box<[_]> = output_maps
            .clone()
            .map(|map| ports.audio_output(map))
            .collect();

        let plugin_ports = self.activation.ports();
        let event_inputs: Box<[_]> = (0..plugin_ports.event_inputs.len())
            .map(|_| ports.event_input())
            .collect();
        let capacity = &self.setup.capacity;
        let rate = |events: usize| {
            let events = u32::try_from(events).unwrap_or(u32::MAX);
            FixedRate::new(events).unwrap_or(FixedRate::MAX)
        };
        let out_events = usize::try_from(capacity.out_events.get()).unwrap_or(usize::MAX);
        let event_outputs: Box<[_]> = (0..plugin_ports.event_outputs.len())
            .map(|_| ports.event_output(rate(out_events)))
            .collect();
        let notes = usize::try_from(capacity.notes.get()).unwrap_or(usize::MAX);
        if !event_outputs.is_empty() {
            ports.set_final_call(rate(Record::new(notes).max_releases()));
        }
        let latency = self.activation.latency();
        ports.set_latency(latency);
        ports.set_continuity(self.continuation.continuity);

        let record = NoteRecord::new(
            (event_inputs.len(), event_outputs.len()),
            self.config.groups,
            self.config.bend_range,
            notes,
            self.setup.sample_rate,
        );
        let both = active_inputs(&self.activation).zip(output_maps);
        let channels: Vec<usize> = both
            .map(|(input, output)| input.channels().count().min(output.channels().count()))
            .collect();
        let max_block = cx.config().max_block().get();
        let rest = Rest::new(
            !audio_inputs.is_empty(),
            !event_outputs.is_empty(),
            latency,
            self.activation.tail(),
        );
        let recording = ports.choice(self.config.recording.clone());
        let processor = self.processor.lend(|_| {}).map_err(PrepareError::failed)?;
        let block = PluginBlock {
            processor,
            record: RecordHandover::new(record, &self.continuation.record),
            node: NodeBlock {
                is_offline: cx.config().mode() == RenderMode::Offline,
                limit: self.config.block_limit,
                audio_inputs,
                audio_outputs,
                event_inputs,
                event_outputs,
                knobs,
                transport,
                last_transport,
                recording,
                output: Output::new(capacity),
                output_counted: Losses::ZERO,
                dry: DrySignal::new(&channels, latency.get(), max_block),
                rest,
                values_epoch_seen: None,
                writers: self.continuation.writers.clone(),
            },
        };
        Ok(ports.finish(block))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The test plugin has too few parameters to fill a node, so this asks the check alone.
    #[test]
    fn a_control_past_the_inputs_a_node_can_have_is_refused() {
        let id = |raw: usize| ParamId::new(u32::try_from(raw).expect("a small number"));
        let ids: Vec<_> = (0..=MAX_PORTS_PER_KIND).map(id).collect();
        let check = |ids: &[ParamId], audio_inputs| {
            check_control_inputs(ids, audio_inputs, |_| true, None).map(|driven| driven.len())
        };
        let all_but_one = &ids[..MAX_PORTS_PER_KIND];
        assert_eq!(check(all_but_one, 0), Ok(MAX_PORTS_PER_KIND));
        let refused = PluginNodeError::NoAudioInputLeft(id(MAX_PORTS_PER_KIND));
        assert_eq!(check(&ids, 0), Err(refused));
        // The plugin's own inputs count.
        let refused = PluginNodeError::NoAudioInputLeft(id(MAX_PORTS_PER_KIND - 2));
        assert_eq!(check(all_but_one, 2), Err(refused));
    }
}
