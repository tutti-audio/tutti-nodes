//! A note that goes on: the CV outputs keep their levels with no event and no input, called or skipped.

use crate::rig::{BLOCK, Case, plain, render};
use tutti_midi_nodes_cv::NoteToCv;
use tutti_nodes_contract::midi::{first_address, midi2_ump, note_number, note_on, timed};

/// The blocks of the render.
const BLOCKS: usize = 100;

#[test]
fn a_gate_holding_for_a_hundred_blocks_is_that_of_a_node_called_on_every_block() {
    let holding = Case {
        name: "note to cv, a note on and no note off",
        make: Box::new(|| plain(NoteToCv::legato(note_number(69)))),
        signals: Vec::new(),
        // One octave over the reference, at full velocity.
        events: vec![timed(0, midi2_ump(first_address(), note_on(81, u16::MAX)))],
    };
    let skipping = render(&holding, false, Some(BLOCKS * BLOCK));
    let called = render(&holding, true, Some(BLOCKS * BLOCK));
    let bits = |planes: &[Vec<f32>]| -> Vec<Vec<u32>> {
        planes
            .iter()
            .map(|plane| plane.iter().map(|x| x.to_bits()).collect())
            .collect()
    };
    assert_eq!(bits(&skipping.planes), bits(&called.planes));
    assert_eq!(
        skipping.skipped,
        BLOCKS as u64 - 1,
        "a node at a level sleeps at it"
    );
    assert_eq!(skipping.breaches, 0);
    let [gate, _trigger, pitch, velocity] = &skipping.planes[..] else {
        panic!("four outputs");
    };
    assert_eq!(gate.len(), BLOCKS * BLOCK);
    assert!(gate.iter().all(|&x| x == 1.0), "the gate");
    assert!(pitch.iter().all(|&x| x == 1.0), "the pitch, in octaves");
    assert!(velocity.iter().all(|&x| x == 1.0), "the velocity");
}
