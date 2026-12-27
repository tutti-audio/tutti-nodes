//! What a [`HostedPlugin`](crate::HostedPlugin) and its nodes share.
//!
//! The processor and what goes on from block to block are behind a lock that the audio thread only
//! tries. A node takes it for a block. The newest node has the right to it.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use arc_lend::Publisher;
use tutti_graph_node::{Continuity, RunningReader, RunningWriter, running_gauge};
use tutti_plugin::Format;
use tutti_plugin::PluginId;
use tutti_plugin::server::tutti_rt_notify::Notifier;
use tutti_plugin_types::{Accepts, Activation, Setup};
use tutti_rt_lock::Mutex;
use tutti_rt_seqlock::Generation;
use tutti_units::Tail;

use crate::block::PlayingPlugin;
use crate::events::PluginEvent;
use crate::losses::{LossCounters, PluginLosses};
use crate::params::ParamCells;
use crate::plugin::HostedConfig;
use crate::port_choice::{PortChoice, PortConfigs};

/// What a node borrows for a block.
#[derive(Debug)]
pub(crate) struct LentPlugin<P> {
    /// `None` while the plugin restarts, and once it is closed.
    pub(crate) processor: Option<P>,
    pub(crate) playing: PlayingPlugin,
    /// The node that had it last.
    pub(crate) last_node: u64,
    /// The parameters that node had control inputs for. It is never longer than a node has inputs,
    /// which is allocated.
    pub(crate) controlled: Vec<usize>,
    pub(crate) running: RunningWriter,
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
}

pub(crate) struct SharedPlugin<P> {
    pub(crate) lent_plugin: Mutex<LentPlugin<P>>,
    pub(crate) cells: Arc<ParamCells>,
    pub(crate) description: Mutex<ActivatedPlugin>,
    /// What the app asked of the ports.
    pub(crate) port_choice: Mutex<PortChoice>,
    /// Which plugin it is, and its name.
    pub(crate) plugin_id: PluginId,
    pub(crate) name: String,
    /// Counts up when the plugin comes back with other ports or latency: a node made before is
    /// silent from then on.
    pub(crate) ports_and_latency_version: AtomicU32,
    pub(crate) tail_publisher: Mutex<Publisher<Tail>>,
    pub(crate) continuity: Continuity,
    /// The nodes prepared so far. 0 is no node.
    node_count: AtomicU64,
    /// The node that has the right to the plugin.
    right_holder: AtomicU64,
    /// The `HostedPlugin` is gone.
    pub(crate) is_closed: AtomicBool,
    /// Something for a plugin at rest.
    pub(crate) is_woken: AtomicBool,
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

impl<P> fmt::Debug for SharedPlugin<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedPlugin").finish_non_exhaustive()
    }
}

impl<P> SharedPlugin<P> {
    pub(crate) fn new(
        processor: P,
        playing: PlayingPlugin,
        cells: Arc<ParamCells>,
        description: ActivatedPlugin,
        port_choice: PortChoice,
        (plugin_id, name): (PluginId, String),
        (counters, losses): (LossCounters, PluginLosses),
    ) -> Self {
        let (running_writer, running) = running_gauge();
        let tail = Publisher::new(description.activation.tail());
        let controlled = Vec::with_capacity(tutti_graph_node::MAX_PORTS_PER_KIND);
        Self {
            lent_plugin: Mutex::new(LentPlugin {
                processor: Some(processor),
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
            ports_and_latency_version: AtomicU32::new(0),
            tail_publisher: Mutex::new(tail),
            continuity: Continuity::new(),
            node_count: AtomicU64::new(0),
            right_holder: AtomicU64::new(0),
            is_closed: AtomicBool::new(false),
            is_woken: AtomicBool::new(false),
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

    /// The number of a node that is being prepared, greater than those before.
    pub(crate) fn next_node_number(&self) -> u64 {
        self.node_count.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Gives `node` the right, unless a newer one has it: a plan that has the node was taken.
    pub(crate) fn take_right(&self, node: u64) {
        self.right_holder.fetch_max(node, Ordering::AcqRel);
    }

    /// Whether `node` has the right. With no node that has it, `node` gets it.
    pub(crate) fn has_right(&self, node: u64) -> bool {
        match self
            .right_holder
            .compare_exchange(0, node, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => true,
            Err(owner) => owner == node,
        }
    }

    /// Gives up the right of `node`, and returns whether it had it.
    pub(crate) fn give_up_right(&self, node: u64) -> bool {
        self.right_holder
            .compare_exchange(node, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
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
        self.is_woken.store(true, Ordering::Release);
        self.notify_work();
    }

    pub(crate) fn publish_tail(&self, tail: Tail) {
        self.tail_publisher.lock().publish(tail);
    }
}

impl<P> SharedPlugin<P> {
    /// Gives the nodes the processor of a new activation, and returns what the app is told: that
    /// they go on, or that they need replacing.
    pub(crate) fn install_processor(
        &self,
        processor: P,
        config: &HostedConfig,
        description: ActivatedPlugin,
    ) -> PluginEvent {
        let (is_new_shape, latency, has_new_ports) = {
            let mut current = self.description.lock();
            let (old, new) = (&current.activation, &description.activation);
            let has_new_ports = old.ports() != new.ports() || old.layout() != new.layout();
            let is_new_shape = has_new_ports || old.latency() != new.latency();
            let latency = new.latency();
            *current = description.clone();
            (is_new_shape, latency, has_new_ports)
        };
        self.publish_tail(description.activation.tail());
        let mut lent = self.lent_plugin.lock();
        if is_new_shape {
            self.ports_and_latency_version
                .fetch_add(1, Ordering::AcqRel);
            // No node made before plays it any more.
            self.right_holder.store(0, Ordering::Release);
            let (groups, range) = (config.groups, config.bend_range);
            let counters = self.counters.clone();
            lent.playing = PlayingPlugin::new(&description, groups, range, counters);
        } else {
            lent.playing.forget_after_restart();
        }
        lent.processor = Some(processor);
        lent.last_node = 0;
        self.plugin_change_count.fetch_add(1, Ordering::AcqRel);
        drop(lent);
        self.wake_node_and_work();
        if is_new_shape {
            PluginEvent::NeedsNewNode {
                latency,
                has_new_ports,
            }
        } else {
            PluginEvent::Restarted
        }
    }
}
