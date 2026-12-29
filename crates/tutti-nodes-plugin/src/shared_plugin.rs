//! What a [`HostedPlugin`](crate::HostedPlugin) and its nodes share.
//!
//! The processor and what goes on from block to block are behind a lock that the audio thread only
//! tries. A node takes it for a block. The newest node has the right to it.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use arc_lend::Publisher;
use tutti_graph_node::NodeKey;
use tutti_graph_node::{Continuity, RunningReader, RunningWriter, running_gauge};
use tutti_plugin::Format;
use tutti_plugin::PluginId;
use tutti_plugin::server::tutti_rt_notify::Notifier;
use tutti_plugin::{Error, ErrorKind};
use tutti_plugin_types::{Accepts, Activation, Setup};
use tutti_rt_lock::Mutex;
use tutti_rt_seqlock::Generation;
use tutti_ump::function_block::GroupsSpanned;
use tutti_units::{Frame, Semitones, Tail};

use crate::block::PlayingPlugin;
use crate::events::PluginEvent;
use crate::events_in::KeptEvents;
use crate::losses::{LossCounters, PluginLosses};
use crate::node_rights::NodeRights;
use crate::params::{ParamCells, WriteRoute};
use crate::plugin::PluginInstanceId;
use crate::plugin::{HostedConfig, PluginIdentity};
use crate::port_choice::{PortChoice, PortConfigs};
use crate::saved::{PluginSettings, SavedParameter, SavedPlugin};

/// What a node borrows for a block.
#[derive(Debug)]
pub(crate) struct LentPlugin<P> {
    /// `None` while something else has it for a moment, and for good once its server ended.
    pub(crate) processor: Option<P>,
    /// Why there is no processor, where there is none.
    pub(crate) absence: Absence,
    /// The cells whose values a plugin was not given after all, to be given again. It is never
    /// longer than the plugin has parameters, which is allocated.
    pub(crate) refused_values: Vec<usize>,
    /// The events of a removed node's last block, for the node that plays in the next one,
    /// which begins at `handed_over_to`.
    pub(crate) handed_over: KeptEvents,
    pub(crate) handed_over_to: Frame,
    pub(crate) playing: PlayingPlugin,
    /// The node that had it last.
    pub(crate) last_node: u64,
    /// The parameters that node had control inputs for. It is never longer than a node has inputs,
    /// which is allocated.
    pub(crate) controlled: Vec<usize>,
    pub(crate) running: RunningWriter,
}

/// Why a [`LentPlugin`] has no processor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Absence {
    /// The plugin is being deactivated and activated again.
    Restarting,
    /// Its background work is giving it its values: a bounded wait.
    Flushing,
    /// It is taking a saved value: no block plays the state without what goes over it.
    Restoring,
    /// Its server ended, or it could not be activated again.
    Ended,
}

impl<P> LentPlugin<P> {
    /// Takes the processor, and says why it is gone.
    pub(crate) fn take_processor(&mut self, absence: Absence) -> Option<P> {
        self.absence = absence;
        self.processor.take()
    }
}

/// What a plugin was activated with: what a node is made to.
#[derive(Clone, Debug)]
pub(crate) struct ActivatedPlugin {
    pub(crate) format: Format,
    pub(crate) activation: Activation,
    pub(crate) accepts: Accepts,
    pub(crate) setup: Setup,
    pub(crate) port_configs: PortConfigs,
    /// The plugin takes `f32` alone, and the graph's samples are converted for it.
    pub(crate) is_converted: bool,
    /// Counts up with each change of the ports or the latency: a node made for another is silent.
    pub(crate) ports_and_latency_version: u32,
}

/// The locks of the crate have one order. The `controller` of a plugin in a server comes first:
/// any other may be taken while it is held. Of the others no two are held at once, but
/// `lent_plugin` before `ended` and before the cells' `writes`. The audio thread only tries
/// `lent_plugin`, and then `writes`.
pub(crate) struct SharedPlugin<P> {
    pub(crate) instance_id: PluginInstanceId,
    pub(crate) lent_plugin: Mutex<LentPlugin<P>>,
    pub(crate) cells: Arc<ParamCells>,
    pub(crate) description: Mutex<ActivatedPlugin>,
    /// What the app asked of the ports.
    pub(crate) port_choice: Mutex<PortChoice>,
    /// Which plugin it is, and its name.
    pub(crate) plugin_id: PluginId,
    pub(crate) name: String,
    /// Who made it and which version it is, where it says.
    vendor: Option<String>,
    version: Option<String>,
    /// What the app gave, for a plugin that stands in for one that could not be loaded.
    pub(crate) placeholder: Option<Box<SavedPlugin>>,
    /// The nodes found silent beside another and not yet told of.
    pub(crate) silenced: SilencedNodes,
    /// Why it plays no more, where it ended: the kind and reason of an error.
    ended: Mutex<Option<(ErrorKind, String)>>,
    /// The groups and the bend range it was loaded with, which no restart changes.
    groups_and_bend_range: (GroupsSpanned, Semitones),
    /// The cells that the node prepared last has control inputs for.
    pub(crate) cells_with_inputs: Mutex<Box<[usize]>>,
    /// Counts up when the plugin comes back with other ports or latency: a node made before is
    /// silent from then on.
    pub(crate) ports_and_latency_version: AtomicU32,
    pub(crate) tail_publisher: Mutex<Publisher<Tail>>,
    pub(crate) continuity: Continuity,
    /// The nodes prepared so far. 0 is no node.
    node_count: AtomicU64,
    /// Which node plays, and how many there are.
    pub(crate) rights: NodeRights,
    /// The `HostedPlugin` is gone.
    pub(crate) is_closed: AtomicBool,
    /// Something for a plugin at rest. The node clears it.
    pub(crate) is_node_woken: AtomicBool,
    /// Something for the background work of a plugin in a server. The work clears it.
    pub(crate) is_work_woken: AtomicBool,
    /// The notes the plugin holds from its inputs are to be ended: their note-offs will not come.
    pub(crate) must_release_sounding_notes: AtomicBool,
    /// No block gives a written value while a restore runs.
    pub(crate) is_restoring: AtomicBool,
    /// The blocks nodes have run.
    pub(crate) blocks_run: AtomicU64,
    /// What changed the plugin wholesale: restarts, restores and reloads.
    pub(crate) plugin_change_count: AtomicU32,
    pub(crate) running: RunningReader,
    pub(crate) counters: LossCounters,
    pub(crate) losses: PluginLosses,
    /// Wakes the plugin's background work, where it has one.
    pub(crate) work_notifier: OnceLock<Notifier>,
}

/// The keys of nodes, handed from their audio threads to the plugin's work. It neither locks nor
/// allocates. A node found while all slots are full is counted and not told of.
#[derive(Debug, Default)]
pub(crate) struct SilencedNodes([AtomicU64; 4]);

/// A slot holds nothing, a key plus one, or this for a node without a key.
const NO_KEY: u64 = u64::MAX;

impl SilencedNodes {
    pub(crate) fn push(&self, key: Option<NodeKey>) {
        let raw = key.map_or(NO_KEY, |key| key.get().saturating_add(1).min(NO_KEY - 1));
        for slot in &self.0 {
            if slot
                .compare_exchange(0, raw, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                return;
            }
        }
    }

    pub(crate) fn take(&self) -> impl Iterator<Item = Option<NodeKey>> + '_ {
        self.0.iter().filter_map(|slot| {
            let raw = slot.swap(0, Ordering::AcqRel);
            (raw != 0).then(|| (raw != NO_KEY).then(|| NodeKey::new(raw - 1)))
        })
    }
}

impl<P> fmt::Debug for SharedPlugin<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedPlugin").finish_non_exhaustive()
    }
}

impl<P> SharedPlugin<P> {
    pub(crate) fn new(
        processor: Option<P>,
        playing: PlayingPlugin,
        cells: Arc<ParamCells>,
        description: ActivatedPlugin,
        (port_choice, groups_and_bend_range): (PortChoice, (GroupsSpanned, Semitones)),
        PluginIdentity {
            plugin_id,
            name,
            vendor,
            version,
        }: PluginIdentity,
        (counters, losses): (LossCounters, PluginLosses),
    ) -> Self {
        let (running_writer, running) = running_gauge();
        let tail = Publisher::new(description.activation.tail());
        let controlled = Vec::with_capacity(tutti_graph_node::MAX_PORTS_PER_KIND);
        let refused_values = Vec::with_capacity(cells.len());
        Self {
            instance_id: PluginInstanceId::next(),
            lent_plugin: Mutex::new(LentPlugin {
                processor,
                absence: Absence::Restarting,
                refused_values,
                handed_over: KeptEvents::new(0),
                handed_over_to: Frame::ZERO,
                playing,
                last_node: 0,
                controlled,
                running: running_writer,
            }),
            cells,
            description: Mutex::new(description),
            port_choice: Mutex::new(port_choice),
            plugin_id,
            name,
            vendor,
            version,
            placeholder: None,
            silenced: SilencedNodes::default(),
            ended: Mutex::new(None),
            groups_and_bend_range,
            cells_with_inputs: Mutex::new(Box::default()),
            ports_and_latency_version: AtomicU32::new(0),
            tail_publisher: Mutex::new(tail),
            continuity: Continuity::new(),
            node_count: AtomicU64::new(0),
            rights: NodeRights::new(),
            is_closed: AtomicBool::new(false),
            is_node_woken: AtomicBool::new(false),
            is_work_woken: AtomicBool::new(false),
            must_release_sounding_notes: AtomicBool::new(false),
            is_restoring: AtomicBool::new(false),
            blocks_run: AtomicU64::new(0),
            plugin_change_count: AtomicU32::new(0),
            running,
            counters,
            losses,
            work_notifier: OnceLock::new(),
        }
    }

    /// Everything to keep of the plugin that is known here: all but its state, its file and its
    /// bypass.
    pub(crate) fn saved_without_state(&self) -> SavedPlugin {
        let with_inputs = self.cells_with_inputs.lock().clone();
        let writes = self.cells.writes.lock();
        let parameters = self.cells.parameters.iter().enumerate();
        let parameters = parameters
            .filter(|(_, parameter)| parameter.write_route != WriteRoute::NotTaken)
            .map(|(index, parameter)| SavedParameter {
                id: parameter.id,
                name: parameter.name.to_string(),
                is_unconfirmed: self.cells.is_on_its_way(&writes, index),
                value: self.cells.cell(index).load(),
                is_hidden: parameter.is_hidden,
                has_control_input: with_inputs.contains(&index),
            })
            .collect();
        drop(writes);
        let description = self.description.lock();
        let (groups, bend_range) = self.groups_and_bend_range;
        SavedPlugin {
            name: self.name.clone(),
            vendor: self.vendor.clone(),
            version: self.version.clone(),
            settings: PluginSettings {
                port_config: description.port_configs.current,
                layout: Some(description.activation.layout().clone()),
                groups,
                bend_range,
            },
            parameters,
            ports: description.activation.ports().clone(),
            ..SavedPlugin::new(self.plugin_id.clone())
        }
    }

    /// Says that the plugin is closed, and takes its processor to close it with.
    pub(crate) fn close(&self) -> Option<P> {
        self.is_closed.store(true, Ordering::Release);
        self.lent_plugin.lock().take_processor(Absence::Ended)
    }

    /// Says that the plugin plays no more, until it is loaded again.
    pub(crate) fn end(&self, kind: ErrorKind, reason: String) {
        self.lent_plugin.lock().absence = Absence::Ended;
        *self.ended.lock() = Some((kind, reason));
    }

    /// Why it plays no more.
    pub(crate) fn ended(&self) -> Option<Error> {
        let ended = self.ended.lock();
        ended
            .as_ref()
            .map(|(kind, reason)| Error::new(*kind, reason.clone()))
    }

    /// The number of a node that is being prepared, greater than those before.
    pub(crate) fn next_node_number(&self) -> u64 {
        self.node_count.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub(crate) fn generation(&self) -> Generation {
        Generation::new(self.plugin_change_count.load(Ordering::Acquire))
    }

    /// Wakes the plugin's background work. It neither locks nor allocates.
    pub(crate) fn notify_work(&self) {
        if let Some(work) = self.work_notifier.get() {
            work.notify();
        }
    }

    /// Wakes a node at rest, and the work.
    pub(crate) fn wake_node_and_work(&self) {
        self.is_node_woken.store(true, Ordering::Release);
        self.is_work_woken.store(true, Ordering::Release);
        self.notify_work();
    }

    /// The cells a node in a graph moves with a control input: it gives the plugin their values,
    /// with the signal.
    pub(crate) fn cells_under_control_inputs(&self) -> Box<[usize]> {
        let version = self.ports_and_latency_version.load(Ordering::Acquire);
        if !self.rights.has_node(version) {
            return Box::default();
        }
        self.cells_with_inputs.lock().clone()
    }

    pub(crate) fn publish_tail(&self, tail: Tail) {
        self.tail_publisher.lock().publish(tail);
    }
}

impl<P> SharedPlugin<P> {
    /// Gives the nodes the processor of a new activation, and returns what the app is told: that
    /// they go on, or that they need replacing.
    ///
    /// Gives the processor back where the plugin was dropped meanwhile, to be closed.
    pub(crate) fn install_processor(
        &self,
        processor: P,
        config: &HostedConfig,
        description: ActivatedPlugin,
    ) -> Result<PluginEvent, P> {
        // Under this lock, so that a node reads a description and its version together.
        let mut current = self.description.lock();
        let (old, new) = (&current.activation, &description.activation);
        let has_new_ports = old.ports() != new.ports() || old.layout() != new.layout();
        let is_new_shape = has_new_ports || old.latency() != new.latency();
        let latency = new.latency();
        let version = current.ports_and_latency_version + u32::from(is_new_shape);
        let mut description = description;
        description.ports_and_latency_version = version;
        *current = description.clone();
        drop(current);
        self.publish_tail(description.activation.tail());
        let mut lent = self.lent_plugin.lock();
        // Looked at under the lock a drop takes the processor under, after it says so.
        if self.is_closed.load(Ordering::Acquire) {
            return Err(processor);
        }
        *self.ended.lock() = None;
        if is_new_shape {
            self.ports_and_latency_version
                .store(version, Ordering::Release);
            // No node made before plays it any more.
            self.rights.revoke_right();
            let (groups, range) = (config.settings.groups, config.settings.bend_range);
            let counters = self.counters.clone();
            let mut playing = PlayingPlugin::new(&description, groups, range, counters);
            playing
                .events_in
                .take_notes_from(&mut lent.playing.events_in);
            playing.forget_counted_inputs();
            lent.playing = playing;
        } else {
            lent.playing.forget_after_restart();
        }
        self.must_release_sounding_notes
            .store(true, Ordering::Release);
        lent.processor = Some(processor);
        lent.last_node = 0;
        self.plugin_change_count.fetch_add(1, Ordering::AcqRel);
        drop(lent);
        // Not `wake_node_and_work`: a plugin just activated has nothing for a flush, and one
        // would have the plugin while a node made for it starts.
        self.is_node_woken.store(true, Ordering::Release);
        self.notify_work();
        Ok(if is_new_shape {
            PluginEvent::NeedsNewNode {
                latency,
                has_new_ports,
            }
        } else {
            PluginEvent::Restarted
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a drop during a restart relies on: nothing is installed in a closed plugin.
    #[test]
    fn a_closed_plugin_takes_no_processor() {
        let config = HostedConfig::new(&tutti_graph_node::RenderConfig::default());
        let description = ActivatedPlugin {
            format: Format::Clap,
            activation: Activation::new(
                Default::default(),
                Tail::Finite(Default::default()),
                Default::default(),
                Default::default(),
            )
            .expect("no ports"),
            accepts: Default::default(),
            setup: config.setup(Default::default()),
            port_configs: Default::default(),
            is_converted: false,
            ports_and_latency_version: 0,
        };
        let id: PluginId = "clap:a.test".parse().expect("an id");
        let shared = crate::plugin::shared_plugin(
            (),
            &config,
            description.clone(),
            PluginIdentity {
                plugin_id: id,
                name: String::new(),
                vendor: None,
                version: None,
            },
            Arc::new(ParamCells::new(Vec::new())),
            PluginLosses::new(),
        );
        shared.is_closed.store(true, Ordering::Release);
        shared.lent_plugin.lock().processor = None;
        assert!(shared.install_processor((), &config, description).is_err());
        assert!(shared.lent_plugin.lock().processor.is_none());
    }
}
