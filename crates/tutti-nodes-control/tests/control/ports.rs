//! A processor finished on its ports wakes for a cell whose value has not been read since it was
//! written.

use tutti_buffers::ChannelMap;
use tutti_dsp_interpolation::Offset;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, AudioOutput, Declaration, Io, Node, OutputFrame, PrepareContext,
    PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Control, Ports};
use tutti_param::Param;
use tutti_units::{Frame, Hz, Samples};

/// A processor that does nothing: the test reads the cells through clones of its controls, which
/// share what was last read.
struct Idle;

impl Processor<f64> for Idle {
    fn process(&mut self, _io: &mut Io<'_, '_, f64>) {}
}

/// A processor that says on its own that it wakes.
struct Restless;

impl Processor<f64> for Restless {
    fn process(&mut self, _io: &mut Io<'_, '_, f64>) {}

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        true
    }
}

/// A processor that writes 1 in its final call, and 0 before it.
struct Ending(AudioOutput);

impl Processor<f64> for Ending {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        io.audio_output(self.0).plane_mut(0).fill(0.0);
    }

    fn end(&mut self, io: &mut Io<'_, '_, f64>) {
        io.audio_output(self.0).plane_mut(0).fill(1.0);
    }
}

/// A node with one output that a processor on `Ports` writes.
struct EndingNode;

impl Node<f64> for EndingNode {
    fn prepare(
        &mut self,
        _cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut ports = Ports::new();
        let output = ports.audio_output(ChannelMap::MONO);
        Ok(ports.finish(Ending(output)))
    }
}

fn cutoff(ports: &mut Ports, cell: &Param<Hz>) -> Control<Hz> {
    Control::declare(
        ports,
        cell.clone(),
        Offset::Octaves,
        Hz::new(20.0)..=Hz::new(20_000.0),
    )
}

#[test]
fn a_write_to_a_control_or_a_setting_wakes_until_the_cell_is_read() {
    let (frequency, bypass) = (Param::new(Hz::new(1_000.0)), Param::new(false));
    let mut ports = Ports::new();
    let control = cutoff(&mut ports, &frequency);
    let setting = ports.setting(bypass.clone());
    let (declaration, mut processor): (Declaration, _) = ports.finish::<f64>(Idle);
    assert_eq!(declaration.audio_inputs().len(), 1);
    assert!(
        !processor.wakes(Frame::ZERO, Samples::new(1)),
        "nothing is written"
    );

    frequency.store(Hz::new(2_000.0));
    assert!(processor.wakes(Frame::ZERO, Samples::new(1)));
    assert!(
        processor.wakes(Frame::ZERO, Samples::new(1)),
        "asking is not reading"
    );
    let _ = control.value();
    assert!(!processor.wakes(Frame::ZERO, Samples::new(1)));

    bypass.store(true);
    assert!(processor.wakes(Frame::ZERO, Samples::new(1)));
    let _ = setting.value();
    assert!(!processor.wakes(Frame::ZERO, Samples::new(1)));

    // Written and written back between two asks is no change.
    frequency.store(Hz::new(440.0));
    frequency.store(Hz::new(2_000.0));
    assert!(!processor.wakes(Frame::ZERO, Samples::new(1)));
}

#[test]
fn a_processor_that_wakes_of_its_own_still_does_on_ports_with_no_write() {
    let mut ports = Ports::new();
    let _control = cutoff(&mut ports, &Param::new(Hz::new(1_000.0)));
    let (_, mut processor) = ports.finish::<f64>(Restless);
    assert!(processor.wakes(Frame::ZERO, Samples::new(1)));
}

#[test]
fn a_processor_finished_on_its_ports_gets_its_final_call() {
    let mut rig = NodeRig::prepare(&mut EndingNode, RenderConfig::default()).expect("prepared");
    let [output] = rig
        .declaration()
        .audio_outputs()
        .indices()
        .expect("one output");
    let frames = Samples::new(4);
    let at = |frame| {
        OutputFrame::new(
            Frame::new(frame),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        )
    };
    rig.run(frames, at(0)).expect("a block");
    assert_eq!(rig.audio_output(output).plane(0)[..4], [0.0; 4]);
    rig.end(frames, at(4)).expect("the final call");
    assert_eq!(rig.audio_output(output).plane(0)[..4], [1.0; 4]);
}
