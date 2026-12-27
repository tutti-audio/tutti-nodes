//! Clones of the controls: one node, changed from any thread.

use std::sync::{Arc, Barrier};
use std::thread;

use tutti_nodes_sfz::SfzControls;
use tutti_sfz_file::SourceNumber;
use tutti_units::Normalized;

use crate::support::*;

// Clones of the controls cross threads.
const _: () = {
    const fn shared<T: Clone + Send + Sync>() {}
    shared::<SfzControls<f32>>();
    shared::<SfzControls<f64>>();
};

/// A constant of `tenths` on key 60.
fn tone(tenths: u8) -> String {
    format!("<region> sample=c{tenths}.wav key=60 amp_veltrack=0 amplitude_oncc200=100\n")
}

#[test]
fn a_clone_changes_the_same_node() {
    let mut rig = Rig::new(&tone(5), config(8));
    let clone = rig.controls.clone();
    let second = loaded::<f64>(&format!("<control> set_hdcc200=1\n{}", tone(3)));
    let set = clone.set(Arc::clone(&second));
    assert!(Arc::ptr_eq(&rig.controls.loaded(), &second));
    near(rig.play(300, &[on(0, 60)])[299], level(0.3));
    assert!(rig.controls.running().generation.has_reached(set));

    let half = Normalized::new(0.5).expect("0 to 1");
    clone
        .set_controller(SourceNumber::new(200), half)
        .expect("its own");
    assert_eq!(rig.controls.controller(SourceNumber::new(200)), Ok(half));
    near(rig.play(600, &[])[599], level(0.3) * 0.5);
}

/// Whichever `set` comes last, [`SfzControls::loaded`] names the instrument the node plays.
#[test]
fn loaded_names_what_the_node_plays_when_clones_set_at_once() {
    let files = [1, 2, 3, 4, 6, 7].map(|tenths| {
        let text = format!("<control> set_hdcc200=1\n{}", tone(tenths));
        (loaded::<f64>(&text), f64::from(tenths) / 10.0)
    });
    let mut rig = Rig::new(&tone(5), config(8));
    for round in 0..200 {
        let start = Barrier::new(files.len());
        thread::scope(|scope| {
            for (file, _) in &files {
                let (controls, start) = (rig.controls.clone(), &start);
                scope.spawn(move || {
                    start.wait();
                    for _ in 0..32 {
                        controls.set(Arc::clone(file));
                    }
                });
            }
        });
        // A block takes the table there is, and the work then hands over the one that waits.
        rig.play(1, &[]);
        rig.serve();
        let named = rig.controls.loaded();
        let (_, value) = files
            .iter()
            .find(|(file, _)| Arc::ptr_eq(file, &named))
            .expect("one of them");
        // All Sound Off ends the notes of the round before.
        let heard = rig.play(600, &[control(0, 120, 0), on(0, 60)])[599];
        assert!(
            (heard - level(*value)).abs() < 1e-6,
            "round {round}: loaded() names {value}, and the node plays {heard}"
        );
    }
}
