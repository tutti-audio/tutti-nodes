//! A processor finished on its ports wakes for a cell whose value has not been read since it was
//! written.

use tutti_dsp_interpolation::Offset;
use tutti_graph_node::{Declaration, Io, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_param::Param;
use tutti_units::Hz;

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

    fn wakes(&mut self) -> bool {
        true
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
    assert!(!processor.wakes(), "nothing is written");

    frequency.store(Hz::new(2_000.0));
    assert!(processor.wakes());
    assert!(processor.wakes(), "asking is not reading");
    let _ = control.value();
    assert!(!processor.wakes());

    bypass.store(true);
    assert!(processor.wakes());
    let _ = setting.value();
    assert!(!processor.wakes());

    // Written and written back between two asks is no change.
    frequency.store(Hz::new(440.0));
    frequency.store(Hz::new(2_000.0));
    assert!(!processor.wakes());
}

#[test]
fn a_processor_that_wakes_of_its_own_still_does_on_ports_with_no_write() {
    let mut ports = Ports::new();
    let _control = cutoff(&mut ports, &Param::new(Hz::new(1_000.0)));
    let (_, mut processor) = ports.finish::<f64>(Restless);
    assert!(processor.wakes());
}

#[test]
fn a_processor_finished_unwoken_does_not_wake_for_a_write() {
    let frequency = Param::new(Hz::new(1_000.0));
    let mut ports = Ports::new();
    let _control = cutoff(&mut ports, &frequency);
    let (_, mut processor) = ports.finish_unwoken::<f64>(Idle);
    frequency.store(Hz::new(2_000.0));
    assert!(!processor.wakes());
}
