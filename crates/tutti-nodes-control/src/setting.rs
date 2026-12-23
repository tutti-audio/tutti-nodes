//! A setting: a stepped cell a node reads on its grid, with no control input.

use std::sync::Arc;
use tutti_param::Stepped;

use crate::ports::Read;

/// A choice or a switch of a node, made by [`Ports::setting`](crate::Ports::setting): the cell an app writes, a [`Stepped`] value (a `bool`, an enum
/// with `#[derive(Stepped)]`), and no control input.
///
/// A control input adds an offset to a value, and an offset to a choice means nothing, so a
/// setting declares no port. A node reads it where it reads its [`Control`](crate::Control)s, at the
/// points of its [`Grid`](crate::Grid), and records [`step`](Self::step) in the same
/// [`DesignedValues`](crate::DesignedValues) as the controls' values, so a write is taken at the next grid point and
/// the design is made again only when the choice moved. After a skip the node reads
/// [`value`](Self::value) at the first frame of its call, as it does the cells of its controls.
///
/// ```
/// use tutti_nodes_control::Ports;
/// use tutti_param::Param;
///
/// let bypass = Param::new(false);
/// let setting = Ports::new().setting(bypass.clone());
/// assert!(!setting.value());
/// assert_eq!(setting.step(), 0.0);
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

    /// The cell's value. A cell written past the last step reads as the last step.
    #[must_use]
    pub fn value(&self) -> S {
        self.cell.load()
    }

    /// The step of [`value`](Self::value) as an `f64`, to record in an [`DesignedValues`](crate::DesignedValues)
    /// beside the values of the node's controls.
    #[must_use]
    pub fn step(&self) -> f64 {
        f64::from(self.value().to_step())
    }
}
