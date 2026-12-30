//! The runner of effect nodes, through its public API: gliding, modulation, a node added late,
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

use toys::{Echo, Mode, Probe};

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
fn a_gliding_control_arrives_in_ten_milliseconds() {
    let (mut node, controls) = Probe::new();
    let mut run = Run::new::<3>(&mut node, 0);
    assert_eq!(run.block(64, &[SIGNAL])[0][63], -12.0);
    controls.level.store(Db::new(0.0));
    // 480 frames at 48 kHz, in steps of 16: the old value first, half way at 240.
    let glide = run.block(512, &[SIGNAL]).remove(0);
    assert_eq!(glide[0], -12.0);
    assert!((glide[240] - -6.0).abs() < 1e-5, "{}", glide[240]);
    assert!(glide[479] < 0.0);
    assert_eq!(glide[480], 0.0);
    assert!(glide.windows(2).all(|pair| pair[0] <= pair[1]));
}

#[test]
fn an_angle_glides_the_short_way() {
    let (mut node, controls) = Probe::new();
    controls.angle.store(Azimuth::new(170.0));
    let mut run = Run::new::<3>(&mut node, 0);
    run.block(64, &[SIGNAL]);
    controls.angle.store(Azimuth::new(-170.0));
    let angle = run.block(512, &[SIGNAL]).remove(1);
    assert!(
        angle.iter().all(|angle| angle.abs() >= 170.0 - 1e-4),
        "it went through the front: {angle:?}"
    );
    assert_eq!(angle[511], -170.0);
}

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

// The check is a debug assertion.
#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "it must say `ramped`")]
fn a_state_that_ramps_a_gliding_control_is_told() {
    let (mut node, controls) = toys::Swell::new();
    let mut run = Run::new::<2>(&mut node, 0);
    controls.level.store(Db::new(-12.0));
    run.block(64, &[SIGNAL]);
    // The rig keeps a node's panic.
    if let Some(message) = run.rig.panic_message() {
        panic!("{message}");
    }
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
