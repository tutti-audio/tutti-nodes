//! The runner of effect nodes, through its public API: modulation, a node added late,
//! rest and waking, and the checks of a node.

mod toys;

use tutti_graph_contract::{Change, Counting, Instance, LatencyBy, Shape, check_node};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, AudioInput, AudioOutput, Node, OutputFrame, RenderConfig,
};
use tutti_nodes_effect::EffectControls;
use tutti_param::Controls;
use tutti_units::{Azimuth, Db, Frame, Samples};

use toys::{Capped, Depth, Echo, Gliding, Mode, Probe};

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// A node run block by block: each call says what its inputs hold, and a port given nothing is
/// silent.
struct Run {
    rig: NodeRig<f32>,
    inputs: Vec<AudioInput>,
    output: AudioOutput,
    frame: u64,
}

impl Run {
    fn new<const PORTS: usize>(node: &mut impl Node<f32>, first: u64) -> Self {
        let rig = NodeRig::prepare(node, RenderConfig::default()).unwrap();
        let inputs = rig
            .declaration()
            .audio_inputs()
            .indices::<PORTS>()
            .unwrap()
            .to_vec();
        let [output] = rig.declaration().audio_outputs().indices().unwrap();
        Self {
            rig,
            inputs,
            output,
            frame: first,
        }
    }

    /// Runs `frames` frames, the inputs in `constants` at one value in every frame, and returns
    /// each output channel.
    fn block(&mut self, frames: usize, constants: &[(usize, f32)]) -> Vec<Vec<f32>> {
        for (index, &port) in self.inputs.iter().enumerate() {
            match constants.iter().find(|(at, _)| *at == index) {
                Some(&(_, value)) => {
                    let mut planes = self.rig.audio_input_mut(port);
                    for channel in 0..planes.channels().count() {
                        planes.plane_mut(channel)[..frames].fill(value);
                    }
                }
                None => self.rig.silence_audio_input(port),
            }
        }
        let start = OutputFrame::new(Frame::new(self.frame), Alignment::ZERO, Arrival::ZERO);
        self.rig.run(Samples::new(frames), start).unwrap();
        self.frame += frames as u64;
        let planes = self.rig.audio_output(self.output);
        (0..planes.channels().count())
            .map(|channel| planes.plane(channel)[..frames].to_vec())
            .collect()
    }

    fn is_resting(&self) -> bool {
        self.rig.has_reported_idle()
    }
}

// The probe writes its values to its two outputs: the level in decibels, and the angle.
const SIGNAL: (usize, f32) = (0, 1.0);

#[test]
fn modulation_the_node_applies_moves_the_value() {
    let (mut node, _controls) = Probe::new();
    let mut run = Run::new::<3>(&mut node, 0);
    assert_eq!(run.block(64, &[SIGNAL, (1, 3.0)])[0][0], -9.0);
    // And is gone with the input.
    assert_eq!(run.block(64, &[SIGNAL])[0][0], -12.0);
}

#[test]
fn a_node_added_late_takes_its_controls_at_once_and_modulation_from_the_grid() {
    let (mut node, controls) = Probe::new();
    let mut run = Run::new::<3>(&mut node, 100);
    controls.level.store(Db::new(-3.0));
    let level = run.block(64, &[SIGNAL, (1, -1.0)]).remove(0);
    // Frame 112 of the output is the first point of the grid.
    assert_eq!(level[..12], [-3.0; 12]);
    assert_eq!(level[12..], [-4.0; 52]);
}

#[test]
fn a_value_written_is_heard_from_the_next_point_of_the_grid() {
    let (mut node, controls) = Probe::new();
    let mut run = Run::new::<3>(&mut node, 0);
    run.block(100, &[SIGNAL]);
    controls.level.store(Db::new(-3.0));
    let level = run.block(64, &[SIGNAL]).remove(0);
    // The block starts at frame 100 of the output, and frame 112 is the next point.
    assert_eq!(level[..12], [-12.0; 12]);
    assert_eq!(level[12..], [-3.0; 52]);
}

#[test]
fn a_block_in_which_nothing_moves_is_one_stretch() {
    let (mut node, controls) = Probe::new();
    let lengths = node.lengths();
    let mut run = Run::new::<3>(&mut node, 0);
    run.block(100, &[SIGNAL]);
    assert_eq!(lengths.take(), (1, 100));
    // A written value and a driven input are read every 16 frames.
    controls.level.store(Db::new(-3.0));
    run.block(64, &[SIGNAL]);
    assert_eq!(lengths.take(), (5, 16));
    run.block(64, &[SIGNAL, (1, 3.0)]);
    assert_eq!(lengths.take(), (5, 16));
    // The block after the input lets go reads the bare value again, and the one after is still.
    run.block(64, &[SIGNAL]);
    lengths.take();
    run.block(64, &[SIGNAL]);
    assert_eq!(lengths.take(), (1, 64));
}

#[test]
fn a_block_in_which_the_state_ramps_is_cut() {
    let (mut node, controls) = Gliding::new();
    let lengths = node.lengths();
    let mut run = Run::new::<3>(&mut node, 0);
    run.block(64, &[SIGNAL]);
    assert_eq!(lengths.take(), (1, 64));
    // The ramp takes 200 frames: the block of the write and the three after it are cut.
    controls.level.store(Db::new(-3.0));
    for _ in 0..4 {
        run.block(64, &[SIGNAL]);
        assert_eq!(lengths.take(), (4, 16));
    }
    run.block(64, &[SIGNAL]);
    assert_eq!(lengths.take(), (1, 64));
}

#[test]
fn a_control_input_the_effect_never_reads_is_refused_by_the_checks_of_a_node() {
    let check = |applies_modulation| {
        check_node(Shape::new(1, 1), LatencyBy::Onset, move || {
            Instance::<f32>::new(Depth::new(applies_modulation))
        })
        .run()
        .map(|_| ())
        .map_err(|failure| failure.to_string())
    };
    check(true).unwrap_or_else(|failure| panic!("{failure}"));
    let refusal = check(false).expect_err("a dead control input");
    assert!(refusal.contains("moves nothing"), "{refusal}");
}

#[test]
fn a_range_reversed_by_what_the_node_is_given_is_refused() {
    let prepared = |top| {
        let mut node = Capped::new(top);
        NodeRig::<f32>::prepare(&mut node, RenderConfig::default()).map(|_| ())
    };
    assert!(prepared(20.0).is_ok());
    for top in [10.0, f64::NAN] {
        let refusal = prepared(top).expect_err("no range").to_string();
        assert!(refusal.contains("control 0 has no range"), "{refusal}");
    }
}

#[test]
fn a_node_rests_when_its_tail_is_over_and_is_never_reset() {
    let (mut node, echo) = Echo::new(100);
    let mut run = Run::new::<1>(&mut node, 0);
    run.block(64, &[SIGNAL]);
    // The echo is 100 frames, the tail the same: two silent blocks sound, then the node rests.
    assert!(run.block(64, &[])[0].iter().any(|&x| x != 0.0));
    assert!(!run.is_resting());
    run.block(64, &[]);
    assert_eq!(run.block(64, &[])[0], [0.0; 64]);
    assert!(run.is_resting());
    assert_eq!(echo.resets(), 0);
    assert!(echo.skipped() > 0, "a skipped block moves the state on");
}

#[test]
fn a_change_of_a_control_wakes_a_resting_node() {
    let (mut node, controls) = Probe::new();
    let mut run = Run::new::<3>(&mut node, 0);
    run.block(64, &[]);
    assert!(run.is_resting());
    controls.mode.store(Mode::Negated);
    run.block(64, &[]);
    assert_eq!(run.block(64, &[SIGNAL])[0][0], 12.0);
}

#[test]
fn the_values_are_read_by_name_in_their_units() {
    let (_node, controls) = Probe::new();
    let values = controls.values();
    assert_eq!(values.level, Db::new(-12.0));
    assert_eq!(values.angle, Azimuth::new(0.0));
    assert_eq!(values.mode, Mode::AsIs);
}

#[test]
fn groups_lists_and_side_chains() {
    let (mut node, controls) = toys::Sum::new(2);
    // A field that `Controls` skips is no control of the node: it has no port below.
    assert!(controls.params().iter().all(|p| p.name() != "unlisted"));
    assert_eq!(controls.unlisted.load(), Db::new(0.0));
    let mut run = Run::new::<6>(&mut node, 0);
    // Inputs: signal, side chain, two weights of the first band, two of the second.
    let constants = [SIGNAL, (1, 10.0), (2, 1.0), (5, 2.0)];
    // (1 + 1) * signal + (0 + 0) from the first band, (1 + 0) + (0 + 2) from the second, plus the
    // side chain.
    assert_eq!(
        run.block(64, &constants)[0][0],
        10.0 + 2.0 + 0.0 + 1.0 + 2.0
    );
    controls.bands[1].muted.store(true);
    assert_eq!(run.block(64, &constants)[0][0], 10.0 + 2.0);
}

fn probe() -> Instance<f32> {
    Instance::new(Probe::new().0)
}

#[test]
fn the_probe_passes_the_checks_of_a_node() {
    check_node(Shape::new(1, 2), LatencyBy::Onset, probe)
        .changes(0.0, || {
            let (node, controls) = Probe::new();
            let level = controls.level.clone();
            let mode = controls.mode.clone();
            let turn = move || level.store(Db::new(-1.0));
            let choose = move || mode.store(Mode::Negated);
            (
                Instance::new(node),
                vec![Change::new("level", turn), Change::new("mode", choose)],
            )
        })
        .run()
        .unwrap_or_else(|failure| panic!("{failure}"));
}

#[test]
fn the_echo_passes_the_checks_of_a_node() {
    check_node(
        Shape::new(1, 0),
        LatencyBy::NotRead("an echo with no direct path"),
        || Instance::new(Echo::new(32).0),
    )
    .run()
    .unwrap_or_else(|failure| panic!("{failure}"));
}
