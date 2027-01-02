//! The counts of what a node lost.

use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_units::Losses;

/// Counts of what was lost, by a node and by the nodes it
/// [continued](crate::PluginNodeConfig::continuing).
///
/// A clone reads the same counts.
///
/// # Examples
///
/// ```no_run
/// use tutti_nodes_plugin::PluginNodeControls;
///
/// fn report(controls: &PluginNodeControls) {
///     println!("{:?} blocks lost", controls.losses.blocks.get());
/// }
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct PluginNodeLosses {
    /// Blocks in which the plugin was there and did not play: it failed the block, was late in a
    /// server, or the slot was busy, as while it takes another instance in. A block with no plugin
    /// in the slot is not counted, and nor is one of a node the slot no longer plays for: another
    /// has taken over from it, or the plugin's ports or layout changed.
    pub blocks: SharedCounter<Losses>,
    /// Events the plugin did not get: those of a block with an empty slot, those after a plugin
    /// failed in a block, those there was no room for, and notes past those the node can keep
    /// track of. Events of a block the slot is busy for are kept, and counted only if they are
    /// dropped before the plugin gets them. What the plugin's processor loses, as the events of a
    /// block it fails, is counted at the next block.
    pub input: SharedCounter<Losses>,
    /// Events the plugin sent that the graph did not get.
    pub output: SharedCounter<Losses>,
    /// Events there is no message or no event for, such as a clock message for the plugin, or a
    /// note expression from the plugin that names no one note.
    pub unsupported: SharedCounter<Losses>,
    /// The transport changes published after the node rendered their frame (`lost`), and the
    /// publications at another rate than the graph's, which the node did not follow (`refused`).
    pub transport: SharedCounter<Losses>,
}

/// The writers behind a [`PluginNodeLosses`].
#[derive(Clone, Debug)]
pub(crate) struct LossWriters {
    pub(crate) blocks: SharedCounterWriter<Losses>,
    pub(crate) input: SharedCounterWriter<Losses>,
    pub(crate) output: SharedCounterWriter<Losses>,
    pub(crate) unsupported: SharedCounterWriter<Losses>,
    pub(crate) transport: SharedCounterWriter<Losses>,
}

impl PluginNodeLosses {
    /// New counts, and the writers that count into them.
    pub(crate) fn new() -> (LossWriters, Self) {
        let (blocks_writer, blocks) = shared_counter();
        let (input_writer, input) = shared_counter();
        let (output_writer, output) = shared_counter();
        let (unsupported_writer, unsupported) = shared_counter();
        let (transport_writer, transport) = shared_counter();
        let writers = LossWriters {
            blocks: blocks_writer,
            input: input_writer,
            output: output_writer,
            unsupported: unsupported_writer,
            transport: transport_writer,
        };
        let losses = Self {
            blocks,
            input,
            output,
            unsupported,
            transport,
        };
        (writers, losses)
    }
}
