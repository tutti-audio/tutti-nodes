//! A switch or a choice a node reads, with no control input.

use std::sync::Arc;
use tutti_param::Stepped;

use crate::ports::Read;

/// A switch or a choice of a node that your program can change while it plays.
///
/// The knob is a [`Param`](tutti_param::Param) of a [`Stepped`] value: a `bool`, or an enum with
/// `#[derive(Stepped)]`. There is no control input, since adding a signal to a choice means
/// nothing. Make one with [`Ports::setting`](crate::Ports::setting).
///
/// Read it where the node reads its [`Control`](crate::Control)s. Pass [`step`](Self::step) to the
/// same [`DesignedValues`](crate::DesignedValues), so that a change redoes the work that depends on
/// it.
///
/// # Examples
///
/// ```
/// use tutti_nodes_control::Ports;
/// use tutti_param::Param;
///
/// let bypass = Param::new(false);
/// let setting = Ports::new().setting(bypass.clone());
/// assert!(!setting.value());
/// assert_eq!(setting.step(), 0.0);
///
/// bypass.store(true);
/// assert!(setting.value());
/// assert_eq!(setting.step(), 1.0);
/// ```
#[derive(Clone, Debug)]
pub struct Setting<S: Stepped> {
    cell: Arc<Read<S>>,
}

impl<S: Stepped> Setting<S> {
    pub(crate) const fn new(cell: Arc<Read<S>>) -> Self {
        Self { cell }
    }

    /// Returns the knob's value.
    ///
    /// A knob written past the last choice reads as the last choice.
    #[must_use]
    pub fn value(&self) -> S {
        self.cell.load()
    }

    /// Returns the number of the choice as an `f64`, starting at 0.
    #[must_use]
    pub fn step(&self) -> f64 {
        f64::from(self.value().to_step())
    }
}
