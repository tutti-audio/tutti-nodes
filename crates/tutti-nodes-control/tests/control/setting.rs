//! A setting reads its cell as the value and as the step the design is recorded with.

use tutti_nodes_control::{DesignedValues, Ports};
use tutti_param::{Param, Stepped};

#[derive(Clone, Copy, Debug, PartialEq, Stepped)]
enum Mode {
    Off,
    Low,
    High,
}

/// A setting gives the value of its cell and the step that value has, the steps being the
/// variants in the order written.
#[test]
fn a_setting_reads_the_value_and_the_step_of_its_cell() {
    let cell = Param::new(Mode::Off);
    let setting = Ports::new().setting(cell.clone());
    for (mode, step) in [(Mode::Off, 0.0), (Mode::Low, 1.0), (Mode::High, 2.0)] {
        cell.store(mode);
        assert_eq!(setting.value(), mode);
        assert_eq!(setting.step(), step);
    }
    let switch = Param::new(true);
    assert_eq!(Ports::new().setting(switch).step(), 1.0);
}

/// Recorded in an `DesignedValues` beside a control's value, a write to a setting is a move and a write of
/// the value it already has is not.
#[test]
fn a_write_to_a_setting_moves_an_aimed_once() {
    let cell = Param::new(Mode::Low);
    let setting = Ports::new().setting(cell.clone());
    let mut designed = DesignedValues::new([1_000.0, setting.step()]);
    assert!(!designed.update([1_000.0, setting.step()]));
    cell.store(Mode::High);
    assert!(designed.update([1_000.0, setting.step()]));
    assert!(!designed.update([1_000.0, setting.step()]));
    cell.store(Mode::High);
    assert!(!designed.update([1_000.0, setting.step()]));
}
