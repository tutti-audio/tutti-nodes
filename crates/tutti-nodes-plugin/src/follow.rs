//! What a plugin says, taken into its cells and its shared: the same for both hostings.

use std::collections::BTreeSet;

use tutti_param::Stamp;
use tutti_plugin::param::ParamId;
use tutti_plugin::{EditKind, Notice, RestartReasons};
use tutti_units::Normalized;

use crate::events::{NewerWrites, PluginEvent};
use crate::params::{Asked, Question};
use crate::shared_plugin::SharedPlugin;

/// What a notice asks of the side of the hosting.
#[derive(Debug, PartialEq)]
pub(crate) enum NoticeAction {
    Nothing,
    /// Follow the value your user gave a parameter in the plugin's window.
    FollowEdit(ParamId, Normalized),
    /// Restart the plugin.
    Restart,
    /// Read every value again.
    ReadValues,
}

/// The cells to ask the plugin about: it gave a value that may be older than what the app wrote.
#[derive(Debug, Default)]
pub(crate) struct ValueFollower {
    pub(crate) values_to_read: BTreeSet<usize>,
    /// How far the plugin was at the last such read: what was written, and the blocks run.
    read_at: Option<(Stamp, u64)>,
}

impl ValueFollower {
    /// Has the cells `0..count` read from the plugin, without a word to the app.
    pub(crate) fn read_again(&mut self, count: usize) {
        self.values_to_read.extend(0..count);
        self.read_at = None;
    }

    /// Puts into its cell the value the plugin has of `id`, which it answered to `asked`.
    pub(crate) fn follow_value<P>(
        &mut self,
        shared: &SharedPlugin<P>,
        id: ParamId,
        value: Normalized,
        asked: &Asked,
    ) -> bool {
        let Some(index) = shared.cells.find_index(id) else {
            return true;
        };
        // Under a control input the plugin has the cell's value plus the signal, but for a
        // state it has just restored: that is not what is kept.
        if asked.question() != Question::Restore && shared.cells_with_inputs.lock().contains(&index)
        {
            self.values_to_read.remove(&index);
            return shared.cells.cell(index).load() == value;
        }
        let is_followed = shared.cells.follow(index, value, asked);
        if is_followed || shared.cells.writes.lock().is_written(index) {
            // Else the plugin has the value, or is about to get the app's.
            self.values_to_read.remove(&index);
        } else {
            self.values_to_read.insert(index);
        }
        is_followed
    }

    /// Whether to read again the cells that kept the app's value, `now` being what was written and
    /// the blocks run: only once that has moved, as a read before then brings the same.
    pub(crate) fn is_read_due(&mut self, now: (Stamp, u64)) -> bool {
        let is_due = !self.values_to_read.is_empty() && self.read_at != Some(now);
        if is_due {
            self.read_at = Some(now);
            self.values_to_read.clear();
        }
        is_due
    }

    /// Follows every value of `values`, and returns which cells kept the app's.
    pub(crate) fn follow_values<P>(
        &mut self,
        shared: &SharedPlugin<P>,
        values: &[(ParamId, Normalized)],
        asked: &Asked,
    ) -> NewerWrites {
        let mut newer = NewerWrites::default();
        for &(id, value) in values {
            if !self.follow_value(shared, id, value, asked) {
                newer.ids.push(id);
            }
        }
        newer.ids.sort_unstable();
        newer
    }

    /// Puts into its cell the value your user gave `id` in the plugin's window, and has it read
    /// again: what was given the plugin since it said so is newer.
    pub(crate) fn follow_edit<P>(
        &mut self,
        shared: &SharedPlugin<P>,
        id: ParamId,
        value: Normalized,
    ) {
        let Some(index) = shared.cells.find_index(id) else {
            return;
        };
        let asked = shared.cells.ask(Question::Change);
        if shared.cells.follow(index, value, &asked) {
            self.values_to_read.insert(index);
            self.read_at = None;
        }
    }

    /// Takes `notice`, and returns the event for the app and what the hosting has to do.
    pub(crate) fn take_notice<P>(
        shared: &SharedPlugin<P>,
        notice: Notice,
    ) -> (Option<PluginEvent>, NoticeAction) {
        match notice {
            Notice::Edit { id, kind } => {
                let asked = match kind {
                    EditKind::Value(value) => NoticeAction::FollowEdit(id, value),
                    _ => NoticeAction::Nothing,
                };
                (Some(PluginEvent::Edit { id, kind }), asked)
            }
            Notice::Restart(reasons) if reasons.contains(RestartReasons::RELOAD) => {
                (Some(PluginEvent::NeedsReload), NoticeAction::Nothing)
            }
            Notice::Restart(_) => (None, NoticeAction::Restart),
            notice => {
                let asked = match notice {
                    Notice::TailChanged(tail) => {
                        shared.publish_tail(tail);
                        shared.wake_node_and_work();
                        NoticeAction::Nothing
                    }
                    Notice::ProcessRequested | Notice::FlushRequested => {
                        shared.wake_node_and_work();
                        NoticeAction::Nothing
                    }
                    Notice::ParamsChanged { values: true, .. } => NoticeAction::ReadValues,
                    _ => NoticeAction::Nothing,
                };
                (Some(PluginEvent::Notice(notice)), asked)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ValueFollower;
    use crate::params::ParamCells;

    #[test]
    fn a_value_on_its_way_is_read_again_only_once_something_has_reached_the_plugin() {
        let cells = ParamCells::new(Vec::new());
        let mut writes = cells.writes.lock();
        let first = (writes.stamp(), 0);
        let mut follower = ValueFollower::default();
        follower.values_to_read.insert(0);
        let mut reads = 0;
        for _ in 0..100 {
            reads += usize::from(follower.is_read_due(first));
            // It came back older than what the app wrote.
            follower.values_to_read.insert(0);
        }
        assert_eq!(reads, 1);
        // A block ran.
        assert!(follower.is_read_due((first.0, 1)));
        follower.values_to_read.insert(0);
        writes.forget_writes();
        assert!(follower.is_read_due((writes.stamp(), 1)));
    }
}
