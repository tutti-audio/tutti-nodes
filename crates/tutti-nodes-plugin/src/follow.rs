//! What a plugin says, taken into its cells and its shared: the same for both hostings.

use std::collections::BTreeSet;

use tutti_param::Stamp;
use tutti_plugin::param::ParamId;
use tutti_plugin::{EditKind, Notice, RestartReasons};
use tutti_units::Normalized;

use crate::events::{NewerWrites, PluginEvent};
use crate::shared_plugin::SharedPlugin;

/// What a notice asks of the side of the hosting.
#[derive(Debug, PartialEq)]
pub(crate) enum NoticeAction {
    Nothing,
    /// Restart the plugin.
    Restart,
    /// Read every value again.
    ReadValues,
}

/// The cells to ask the plugin about: it gave a value that may be older than what the app wrote.
#[derive(Debug, Default)]
pub(crate) struct ValueFollower {
    pub(crate) values_to_read: BTreeSet<usize>,
    /// What the plugin had at the last read of every value.
    read_at: Option<Stamp>,
}

impl ValueFollower {
    /// Puts into its cell the value the plugin has of `id`, which it gave after all up to
    /// `since` had gone to it.
    pub(crate) fn follow_value<P>(
        &mut self,
        shared: &SharedPlugin<P>,
        id: ParamId,
        value: Normalized,
        since: Stamp,
    ) -> bool {
        let Some(index) = shared.cells.find_index(id) else {
            return true;
        };
        let mut reader = shared.cells.write_reader.lock();
        let is_followed = reader.follow(index, value, since);
        if is_followed || reader.writes.is_written(index) {
            // Else the plugin has the value, or is about to get the app's.
            self.values_to_read.remove(&index);
        } else {
            self.values_to_read.insert(index);
        }
        is_followed
    }

    /// Whether to read every value again now, as `is_asked` when the plugin said that they
    /// changed, or it was restarted, and else for the cells that kept the app's value. `since`
    /// stamps what the plugin has: those cells are read again only once that has moved, as a
    /// read before then brings the same.
    pub(crate) fn is_read_due(&mut self, is_asked: bool, since: Stamp) -> bool {
        let is_due = is_asked || (!self.values_to_read.is_empty() && self.read_at != Some(since));
        if is_due {
            self.read_at = Some(since);
            self.values_to_read.clear();
        }
        is_due
    }

    /// Follows every value of `values`, and returns which cells kept the app's.
    pub(crate) fn follow_values<P>(
        &mut self,
        shared: &SharedPlugin<P>,
        values: &[(ParamId, Normalized)],
        since: Stamp,
    ) -> NewerWrites {
        let mut newer = NewerWrites::default();
        for &(id, value) in values {
            if !self.follow_value(shared, id, value, since) {
                newer.ids.push(id);
            }
        }
        newer.ids.sort_unstable();
        newer
    }

    /// Takes `notice`, and returns the event for the app and what the hosting has to do.
    pub(crate) fn take_notice<P>(
        &mut self,
        shared: &SharedPlugin<P>,
        notice: Notice,
    ) -> (Option<PluginEvent>, NoticeAction) {
        match notice {
            Notice::Edit { id, kind } => {
                if let EditKind::Value(value) = kind {
                    let since = shared.cells.write_reader.lock().processed_stamp;
                    self.follow_value(shared, id, value, since);
                }
                (Some(PluginEvent::Edit { id, kind }), NoticeAction::Nothing)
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
        let mut reader = cells.write_reader.lock();
        let first = reader.writes.stamp();
        let mut follower = ValueFollower::default();
        follower.values_to_read.insert(0);
        let mut reads = 0;
        for _ in 0..100 {
            reads += usize::from(follower.is_read_due(false, first));
            // It came back older than what the app wrote.
            follower.values_to_read.insert(0);
        }
        assert_eq!(reads, 1);
        reader.writes.forget_writes();
        let later = reader.writes.stamp();
        assert!(later != first);
        assert!(follower.is_read_due(false, later));
        // What the plugin says is read at once.
        assert!(follower.is_read_due(true, later));
    }
}
