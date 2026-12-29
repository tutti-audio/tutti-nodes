//! The counts of what a plugin's nodes lost.

use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_units::Losses;

/// Counts of what was lost since the plugin was loaded, by the nodes it has had.
///
/// A clone reads the same counts.
///
/// # Examples
///
/// ```no_run
/// use tutti_nodes_plugin::HostedPlugin;
///
/// fn report(plugin: &HostedPlugin) {
///     let losses = plugin.losses();
///     println!("{:?} blocks lost", losses.blocks.get());
/// }
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct PluginLosses {
    /// Blocks in which a node that plays the plugin was silent: the plugin failed the block, was
    /// late in a server, or was out of reach for a moment (restarted, reloaded, given values
    /// while no node had it, or busy). Not counted: blocks after its server ended, which
    /// [`PluginEvent::Ended`](crate::PluginEvent::Ended) says, and those of a node that no longer
    /// plays it.
    pub blocks: SharedCounter<Losses>,
    /// Events and parameter changes the plugin did not get. Those it has no room for in a block
    /// are not counted while they wait, which can be several blocks: each takes as many as there
    /// is room for. If more than 1024 wait, they are lost, and counted here.
    pub input: SharedCounter<Losses>,
    /// Events the plugin sent that the graph did not get.
    pub output: SharedCounter<Losses>,
    /// MIDI messages that plugins have no event for, such as clock messages, and those of a group
    /// the plugin does not take.
    pub unsupported: SharedCounter<Losses>,
    /// The transport changes published after a node rendered their frame (`lost`), and the
    /// publications at another rate than the graph's, which the node did not follow (`refused`).
    pub transport: SharedCounter<Losses>,
    /// Events for your app that did not fit because you did not read them.
    pub events: SharedCounter<Losses>,
    /// Blocks of a node that another node had taken the plugin from, while both were rendered:
    /// see [`PluginEvent::NodeSilenced`](crate::PluginEvent::NodeSilenced).
    pub silenced_blocks: SharedCounter<Losses>,
}

/// The writers behind a [`PluginLosses`].
#[derive(Clone, Debug)]
pub(crate) struct LossCounters {
    pub(crate) blocks: SharedCounterWriter<Losses>,
    pub(crate) input: SharedCounterWriter<Losses>,
    pub(crate) output: SharedCounterWriter<Losses>,
    pub(crate) unsupported: SharedCounterWriter<Losses>,
    pub(crate) transport: SharedCounterWriter<Losses>,
    pub(crate) events: SharedCounterWriter<Losses>,
    pub(crate) silenced_blocks: SharedCounterWriter<Losses>,
}

impl PluginLosses {
    /// New counts, and the writers that count into them.
    pub(crate) fn new() -> (LossCounters, Self) {
        let (blocks_writer, blocks) = shared_counter();
        let (input_writer, input) = shared_counter();
        let (output_writer, output) = shared_counter();
        let (unsupported_writer, unsupported) = shared_counter();
        let (transport_writer, transport) = shared_counter();
        let (events_writer, events) = shared_counter();
        let (silenced_blocks_writer, silenced_blocks) = shared_counter();
        let counters = LossCounters {
            blocks: blocks_writer,
            input: input_writer,
            output: output_writer,
            unsupported: unsupported_writer,
            transport: transport_writer,
            events: events_writer,
            silenced_blocks: silenced_blocks_writer,
        };
        let losses = Self {
            blocks,
            input,
            output,
            unsupported,
            transport,
            events,
            silenced_blocks,
        };
        (counters, losses)
    }
}
