//! A control: a cell, how a control input moves it, the range it stays in and its port.

use core::ops::{Range, RangeInclusive};
use std::sync::Arc;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_graph_node::{AudioInput, AudioInputs};
use tutti_param::{Param, ParamValue};
use tutti_units::Quantity;

use crate::Ports;
use crate::ports::Read;

/// One control of a node: the cell an app writes, the mono control input that moves it, how the
/// input moves it ([`Offset`]) and the range the result stays in.
///
/// A node adds the control input to its [`Ports`] with [`declare`](Self::declare), which keeps
/// the port the declaration returns, so the node names the port nowhere else, and adds the cell to
/// the cells whose writes wake the node ([`Ports::finish`]). Every read of the cell is recorded. A processor
/// reads the control at a frame with [`value_at`](Self::value_at), and asks [`is_silent`](Self::is_silent)
/// whether its input is silent in the block. A runner that takes a per-frame signal is given the
/// input itself with [`modulation`](Self::modulation) and the control's [`value`](Self::value) as
/// its base.
///
/// ```
/// use tutti_dsp_interpolation::Offset;
/// use tutti_nodes_control::{Control, Ports};
/// use tutti_param::Param;
/// use tutti_units::Hz;
///
/// let mut ports = Ports::new();
/// let cutoff = Control::declare(
///     &mut ports,
///     Param::new(Hz::new(1_000.0)),
///     Offset::Octaves,
///     Hz::new(20.0)..=Hz::new(20_000.0),
/// );
/// assert_eq!(cutoff.value(), 1_000.0);
/// assert_eq!(ports.audio_inputs().len(), 1);
/// ```
#[derive(Clone, Debug)]
pub struct Control<U: ParamValue> {
    cell: Arc<Read<U>>,
    offset: Offset,
    low: f64,
    high: f64,
    port: AudioInput,
}

impl<U: ParamValue + Quantity + Send + Sync + 'static> Control<U> {
    /// Adds a mono control input to `ports` and returns the control that reads it: `cell` moved by
    /// the input as `offset` says, and kept inside `range`.
    pub fn declare(
        ports: &mut Ports,
        cell: Param<U>,
        offset: Offset,
        range: RangeInclusive<U>,
    ) -> Self {
        Self {
            cell: ports.read(cell, |value| value.get().to_bits()),
            offset,
            low: range.start().get(),
            high: range.end().get(),
            port: ports.audio_input(ChannelMap::MONO),
        }
    }

    /// The port of the control input.
    #[must_use]
    pub const fn port(&self) -> AudioInput {
        self.port
    }

    /// The cell's value, kept inside the range: the control with nothing on its input.
    #[must_use]
    pub fn value(&self) -> f64 {
        self.clamped(self.cell.load().get())
    }

    /// Whether the control input is silent in this block, so the control is
    /// [`value`](Self::value) at every frame of it.
    #[must_use]
    pub fn is_silent<F: Float>(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        inputs.is_silent(self.port)
    }

    /// The control at `frame` of the block: the cell moved by the control input at that frame,
    /// kept inside the range. A silent input gives [`value`](Self::value) without reading it.
    ///
    /// # Panics
    ///
    /// If `frame` is not a frame of the block, or the control was declared on another node.
    #[must_use]
    pub fn value_at<F: Float>(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> f64 {
        if inputs.is_silent(self.port) {
            return self.value();
        }
        let offset = inputs.get(self.port).plane(0)[frame].into();
        self.clamped(self.offset.apply(self.cell.load().get(), offset))
    }

    /// The control input over the frames `frames` of the block as a signal a runner adds to the
    /// control: the input's own plane, not a copy, with the control's [`Offset`]. An unwired input
    /// reads silence, which is a signal of zeros and moves nothing.
    ///
    /// The runner adds it to the value it was retargeted to ([`value`](Self::value)), so neither
    /// the control's range nor its clamp applies to the sum: the runner keeps it in its own
    /// domain. A frame that is not finite is 0.
    ///
    /// # Panics
    ///
    /// If `frames` is not a range of frames of the block, or the control was declared on another
    /// node.
    #[must_use]
    pub fn modulation<'b, F: Float>(
        &self,
        inputs: &AudioInputs<'_, 'b, F>,
        frames: Range<usize>,
    ) -> Modulation<'b, F> {
        Modulation {
            law: self.offset,
            frames: &inputs.get(self.port).plane(0)[frames],
        }
    }

    /// `value` inside the range; NaN reads as the low end.
    fn clamped(&self, value: f64) -> f64 {
        value.max(self.low).min(self.high)
    }
}
