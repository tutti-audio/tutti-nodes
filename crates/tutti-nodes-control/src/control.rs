//! A control: a knob, its control input and the range it stays in.

use core::ops::{Range, RangeInclusive};
use std::sync::Arc;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_graph_node::{AudioInput, AudioInputs, PortLabel};
use tutti_param::atomic_float::AtomicF64;
use tutti_param::{Param, ParamCell, ParamValue};
use tutti_units::Quantity;

use crate::Ports;
use crate::ports::Read;

/// A number a node can be told to change while it plays, with its knob and its control input.
///
/// The knob is a [`Param`] that your program keeps a clone of. The control input is a mono audio
/// input that this adds to the node. See [How a control moves](crate#how-a-control-moves).
///
/// # Examples
///
/// A filter's cutoff, from 20 Hz to 20 kHz, where the input counts in octaves:
///
/// ```
/// use tutti_dsp_interpolation::Offset;
/// use tutti_nodes_control::{Control, Ports};
/// use tutti_param::Param;
/// use tutti_units::Hz;
///
/// let knob = Param::new(Hz::new(1_000.0));
/// let mut ports = Ports::new();
/// let range = Hz::new(20.0)..=Hz::new(20_000.0);
/// let cutoff = Control::declare(&mut ports, knob.clone(), Offset::Octaves, range);
///
/// assert_eq!(cutoff.value(), 1_000.0);
/// assert_eq!(ports.audio_inputs().len(), 1); // the control input
///
/// // A value outside the range is kept in the knob, and limited when read.
/// knob.store(Hz::new(96_000.0));
/// assert_eq!(cutoff.value(), 20_000.0);
/// ```
///
/// The [crate page](crate#examples) has a whole node that reads one.
#[derive(Clone, Debug)]
pub struct Control<U: ParamValue> {
    cell: Arc<Read<U>>,
    offset: Offset,
    low: f64,
    high: f64,
    port: AudioInput,
}

impl<U: ParamValue + Quantity + Send + Sync + 'static> Control<U> {
    /// Adds a mono control input to `ports` and returns the control that reads it.
    ///
    /// `cell` is the knob, `offset` says how the input moves its value and `range` is where the
    /// result stays. The input is a [control input](tutti_graph_node::Declaration::control_input),
    /// never the node's main input, labelled with [`control_label`] of `cell`.
    ///
    /// See [`Control`] for an example.
    pub fn declare(
        ports: &mut Ports,
        cell: Param<U>,
        offset: Offset,
        range: RangeInclusive<U>,
    ) -> Self {
        let port = ports.control_input(ChannelMap::MONO, control_label(&cell.to_cell()));
        Self {
            cell: ports.read(cell, |value| value.get().to_bits()),
            offset,
            low: range.start().get(),
            high: range.end().get(),
            port,
        }
    }

    /// Returns the port of the control input.
    #[must_use]
    pub const fn port(&self) -> AudioInput {
        self.port
    }

    /// Returns the knob's value, kept inside the range.
    ///
    /// This is the control's value when nothing is wired to its input. A NaN in the knob reads as
    /// the low end of the range.
    #[must_use]
    pub fn value(&self) -> f64 {
        self.clamped(self.cell.load().get())
    }

    /// Returns whether the control input is silent in this block.
    ///
    /// A silent input leaves the control at [`value`](Self::value) on every frame, so a node may
    /// work that value out once.
    ///
    /// # Panics
    ///
    /// May panic if the control was declared on another node.
    ///
    /// # Examples
    ///
    /// In a processor, where `inputs` comes from `io.audio()`:
    ///
    /// ```
    /// use tutti_graph_node::AudioInputs;
    /// use tutti_nodes_control::Control;
    /// use tutti_units::Hz;
    ///
    /// fn steady(cutoff: &Control<Hz>, inputs: &AudioInputs<'_, '_, f32>) -> Option<f64> {
    ///     cutoff.is_silent(inputs).then(|| cutoff.value())
    /// }
    /// ```
    #[must_use]
    pub fn is_silent<F: Float>(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        inputs.is_silent(self.port)
    }

    /// Returns the value of the control on frame `frame` of the block.
    ///
    /// This is the knob's value moved by the input on that frame, kept inside the range. A silent
    /// input is not read, and gives [`value`](Self::value).
    ///
    /// # Panics
    ///
    /// Panics if the input carries a signal and `frame` is past the end of the block. May panic if
    /// the control was declared on another node.
    ///
    /// See the [crate page](crate#examples) for an example.
    #[must_use]
    pub fn value_at<F: Float>(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> f64 {
        if inputs.is_silent(self.port) {
            return self.value();
        }
        self.apply_at(inputs, self.cell.load().get(), frame)
    }

    /// Returns `base` moved by the input on frame `frame` of the block, kept inside the range.
    ///
    /// It is for a node that does not take the knob's value as it is, such as one that glides to
    /// it: `base` stands where the knob's value would. A silent input moves nothing.
    ///
    /// # Panics
    ///
    /// As [`value_at`](Self::value_at).
    ///
    /// # Examples
    ///
    /// In a processor, where `gliding` is the node's own value on this frame:
    ///
    /// ```
    /// use tutti_graph_node::AudioInputs;
    /// use tutti_nodes_control::Control;
    /// use tutti_units::Hz;
    ///
    /// fn cutoff_at(
    ///     cutoff: &Control<Hz>,
    ///     inputs: &AudioInputs<'_, '_, f32>,
    ///     gliding: f64,
    ///     frame: usize,
    /// ) -> f64 {
    ///     cutoff.apply_at(inputs, gliding, frame)
    /// }
    /// ```
    #[must_use]
    pub fn apply_at<F: Float>(
        &self,
        inputs: &AudioInputs<'_, '_, F>,
        base: f64,
        frame: usize,
    ) -> f64 {
        if inputs.is_silent(self.port) {
            return self.clamped(base);
        }
        let offset = inputs.get(self.port).plane(0)[frame].into();
        self.clamped(self.offset.apply(base, offset))
    }

    /// Returns the control input over some frames of the block, as a signal for a DSP processor.
    ///
    /// Use it when the processor takes one value per frame itself. Give it [`value`](Self::value)
    /// as the base, and it adds the [`Modulation`] frame by frame. Nothing is copied. An input with
    /// no wire reads as zeros, which move nothing.
    ///
    /// The range of the control is not applied to the sum. The processor keeps it in its own
    /// limits. [`Modulation::apply`] ignores a frame that is NaN or infinite.
    ///
    /// # Panics
    ///
    /// Panics if `frames` reaches past the end of the block. May panic if the control was declared
    /// on another node.
    ///
    /// # Examples
    ///
    /// The first 16 frames of a block, in a processor:
    ///
    /// ```
    /// use tutti_dsp_interpolation::Modulation;
    /// use tutti_graph_node::AudioInputs;
    /// use tutti_nodes_control::Control;
    /// use tutti_units::Hz;
    ///
    /// fn first_frames<'a>(cutoff: &Control<Hz>, inputs: &AudioInputs<'_, 'a, f32>) -> Modulation<'a, f32> {
    ///     cutoff.modulation(inputs, 0..16)
    /// }
    /// ```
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

/// Returns the label of the control input that the knob `cell` moves.
///
/// Use it to find that input, to wire something to it, when a node has several. Give the label to
/// `Declaration::find_audio_input`.
///
/// Every clone of a knob has the same label, and no other knob has it while a clone exists. Do not
/// save a label: a node that is built again, or another launch of the program, has others.
///
/// # Examples
///
/// ```
/// use tutti_dsp_interpolation::Offset;
/// use tutti_nodes_control::{Control, Ports, control_label};
/// use tutti_param::Param;
/// use tutti_units::Hz;
///
/// let cutoff = Param::new(Hz::new(1_000.0));
/// let mut ports = Ports::new();
/// let range = Hz::new(20.0)..=Hz::new(20_000.0);
/// let control = Control::declare(&mut ports, cutoff.clone(), Offset::Octaves, range);
///
/// let label = control_label(&cutoff.to_cell());
/// assert_eq!(ports.find_audio_input(label), Some(control.port()));
/// ```
#[must_use]
pub fn control_label(cell: &ParamCell) -> PortLabel {
    let shared: Arc<AtomicF64> = cell.clone().into();
    PortLabel::new(Arc::as_ptr(&shared).addr() as u64)
}
