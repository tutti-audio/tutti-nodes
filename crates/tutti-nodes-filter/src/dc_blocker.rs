//! The DC blocker node.

use crate::design::cutoff_range;
use crate::runner::{Aim, Runner, section_engine};
use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_section::{Filter, FirstOrder};
use tutti_graph_controls::{Control, Ports};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Hz, SampleRate};

/// The knob of a [`DcBlocker`]: its corner frequency.
///
/// Clones are the same knob, so any thread can have one. The node limits it to
/// [`MIN_CUTOFF`](crate::MIN_CUTOFF) up to 0.499 of the sample rate when it reads it.
#[derive(Clone, Debug, Controls)]
pub struct DcBlockerControls {
    /// The corner, below which the signal is taken away. A control input moves it in octaves.
    ///
    /// A constant input fades away with the time constant `1 / (2 pi corner)`.
    pub corner: Param<Hz>,
}

/// Removes a constant offset (*DC*) from a signal, and keeps the sound.
///
/// An offset wastes headroom and can click when a sound starts or stops. A low corner, such as
/// 20 Hz, leaves what you hear almost as it was.
///
/// # How loud it is
///
/// The gain is 0 at DC and `2 / (1 + R)` at Nyquist, where `R = exp(-2 pi corner / rate)`. For a
/// corner far below the sample rate it is close to `1 / sqrt 2` (3 dB down) at the corner. The
/// filter is `(1 - z^-1) / (1 - R z^-1)`, from `tutti-dsp-section`.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the corner control input, mono: octaves to add |
/// | audio output 0 | the result, with the signal's channels |
///
/// # Latency, tail and idle
///
/// There is no latency. With its inputs silent it rests once it has rung out, to 120 dB down.
///
/// # Changing the corner
///
/// The knob and the control input are read every [`GRID`](crate::GRID) frames (16), and the filter
/// glides there over 16 frames.
///
/// # Examples
///
/// A constant signal fades away:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_filter::DcBlocker;
/// use tutti_units::Hz;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut blocker, _controls) = DcBlocker::<f32>::new(ChannelMap::MONO, Hz::new(100.0));
///
/// let mut rig = NodeRig::prepare(&mut blocker, RenderConfig::default())?;
/// let [signal, _corner] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
///
/// let heard = rig.audio_output(out);
/// assert!(heard.plane(0)[0] > 0.9); // the step comes through at first
/// assert!(heard.plane(0)[511].abs() < 0.01); // about 76 samples a time constant
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct DcBlocker<F> {
    map: ChannelMap,
    corner: Param<Hz>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> DcBlocker<F> {
    /// Creates a DC blocker for the channels of `map`, and the knob of its corner.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_filter::DcBlocker;
    /// use tutti_units::Hz;
    ///
    /// let (_node, controls) = DcBlocker::<f32>::new(ChannelMap::STEREO, Hz::new(20.0));
    /// controls.corner.store(Hz::new(40.0));
    /// ```
    #[must_use]
    pub fn new(map: ChannelMap, corner: Hz) -> (Self, DcBlockerControls) {
        let controls = DcBlockerControls {
            corner: Param::new(corner),
        };
        let node = Self {
            map,
            corner: controls.corner.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for DcBlocker<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let corner = Control::declare(
            &mut ports,
            self.corner.clone(),
            Offset::Octaves,
            cutoff_range(rate),
        );
        let out = ports.audio_output(self.map);
        let runner = Runner::new(
            BlockerAim { corner },
            rate,
            self.map.channels(),
            signal,
            out,
        );
        ports.set_latency(runner.latency());
        Ok(ports.finish(runner))
    }
}

struct BlockerAim {
    corner: Control<Hz>,
}

impl<F: Float> Aim<F, 1> for BlockerAim {
    type Design = FirstOrder<F>;
    type Engine = Filter<FirstOrder<F>>;

    fn engine(&self, initial: &FirstOrder<F>, width: ChannelCount) -> Self::Engine {
        section_engine(*initial, width)
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.corner.is_silent(inputs)
    }

    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 1] {
        [self.corner.value_at(inputs, frame)]
    }

    fn values(&self) -> [f64; 1] {
        [self.corner.value()]
    }

    fn design(&self, values: [f64; 1], rate: SampleRate) -> FirstOrder<F> {
        FirstOrder::dc_blocker_clamped(Hz::new(values[0]), rate)
    }
}
