//! A model of who plays a plugin, over every order of its threads: the file of the crate, built
//! with loom's atomics.

mod atomic {
    pub(crate) use loom::sync::atomic::{AtomicU64, Ordering};
}

#[path = "../src/node_rights.rs"]
mod node_rights;

use loom::sync::Arc;
use loom::thread;
use node_rights::NodeRights;

/// A newer node is taken while the older one asks for the right, or gives it up.
#[test]
fn the_newer_node_has_the_right_in_every_order() {
    loom::model(|| {
        let rights = Arc::new(NodeRights::new());
        rights.take_right(1);
        let older = {
            let rights = Arc::clone(&rights);
            thread::spawn(move || {
                let _ = rights.has_right(1);
                rights.give_up_right(1);
                // It may ask once more, as `wakes` does.
                let _ = rights.has_right(1);
            })
        };
        rights.take_right(2);
        older.join().unwrap();
        assert!(rights.has_right(2));
        assert!(!rights.has_right(1));
    });
}

/// A node that gives up what it no longer has takes nothing from the one that has it.
#[test]
fn giving_up_takes_from_nobody_else() {
    loom::model(|| {
        let rights = Arc::new(NodeRights::new());
        rights.take_right(2);
        let older = {
            let rights = Arc::clone(&rights);
            thread::spawn(move || assert!(!rights.give_up_right(1)))
        };
        assert!(rights.has_right(2));
        older.join().unwrap();
        assert!(rights.has_right(2));
    });
}

/// Nodes come and go on two threads, and old ones after the plugin changed.
#[test]
fn every_node_is_counted_once() {
    loom::model(|| {
        let rights = Arc::new(NodeRights::new());
        rights.add_node(0);
        let remover = {
            let rights = Arc::clone(&rights);
            thread::spawn(move || {
                rights.remove_node(0);
            })
        };
        rights.add_node(1);
        remover.join().unwrap();
        assert!(!rights.has_node(0));
        assert!(rights.has_node(1));
        assert!(rights.remove_node(1));
        assert!(!rights.has_node(1));
    });
}

/// The plugin changes its ports while an old node asks for the right: a node made for the new
/// ones gets it.
#[test]
fn a_node_made_after_a_revoke_takes_the_right() {
    loom::model(|| {
        let rights = Arc::new(NodeRights::new());
        rights.take_right(1);
        let older = {
            let rights = Arc::clone(&rights);
            thread::spawn(move || {
                let _ = rights.has_right(1);
            })
        };
        rights.revoke_right();
        rights.take_right(2);
        older.join().unwrap();
        assert!(rights.has_right(2));
        assert!(!rights.has_right(1));
    });
}
