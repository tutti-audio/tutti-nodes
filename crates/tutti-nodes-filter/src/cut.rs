//! The cut filter node: a low-pass or a high-pass of a chosen family and order.

use crate::design::{cutoff_range, series, write_series};
use crate::runner::{Aim, Runner, series_engine};
use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_recursive_design::CutDesign;
use tutti_dsp_section::{Series, SeriesFilter, SvfCoefficients};
use tutti_graph_controls::{Control, Ports};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Hz, SampleRate};

/// The most sections a cut filter has: a Linkwitz-Riley filter of order 32.
const SECTIONS: usize = 16;

/// The knob of a [`Cut`]: its cutoff.
///
/// Clones are the same knob, so any thread can have one. The node limits it to
/// [`MIN_CUTOFF`](crate::MIN_CUTOFF) up to 0.499 of the sample rate when it reads it.
#[derive(Clone, Debug, Controls)]
pub struct CutControls {
    /// The cutoff. A control input moves it in octaves.
    ///
    /// What "cutoff" means depends on the design; see [`Cut`].
    pub cutoff: Param<Hz>,
}

/// A steep low-pass or high-pass of a textbook design and an order you choose.
///
/// A [`CutDesign`] says which way it cuts, which family (Butterworth, Chebyshev I
/// or II, elliptic or Linkwitz-Riley) and which *order*: the higher, the steeper. The designs are
/// those of `tutti-dsp-recursive-design`. For a filter you sweep fast, use [`Svf`](crate::Svf).
///
/// # What the cutoff means
///
/// | Family | gain at the cutoff |
/// |---|---|
/// | Butterworth | `1 / sqrt 2`, 3.01 dB down, at any order |
/// | Linkwitz-Riley | `1 / 2`, 6.02 dB down |
/// | Chebyshev I, elliptic | the ripple down: the edge of the passband |
/// | Chebyshev II | the attenuation down: the edge of the stopband |
///
/// A low-pass has the gain 1 at DC, except that an even order of Chebyshev I or elliptic is the
/// ripple down there. A high-pass has none. A Linkwitz-Riley low-pass and high-pass whose
/// Butterworth half is of even order add back up to a flat level.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the cutoff control input, mono: octaves to add |
/// | audio output 0 | the filtered signal, with the signal's channels |
///
/// # Latency, tail and idle
///
/// There is no latency. With its inputs silent it rests once it has rung out, to 120 dB down.
///
/// # Changing the cutoff
///
/// The knob and the control input are read every [`GRID`](crate::GRID) frames (16), and the filter
/// glides there over 16 frames.
///
/// # Examples
///
/// A fourth-order Butterworth low-pass keeps a constant signal:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_filter::{Cut, CutAlignment, CutDesign, FilterType, Order};
/// use tutti_units::Hz;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let four = CutAlignment::Butterworth(Order::new(4).unwrap());
/// let design = CutDesign::new(FilterType::LowPass, four)?;
/// let (mut filter, _controls) = Cut::<f32>::new(ChannelMap::MONO, design, Hz::new(2_000.0));
///
/// let mut rig = NodeRig::prepare(&mut filter, RenderConfig::default())?;
/// let [signal, _cutoff] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
/// assert!((rig.audio_output(out).plane(0)[511] - 1.0).abs() < 1e-4);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Cut<F> {
    map: ChannelMap,
    design: CutDesign,
    cutoff: Param<Hz>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Cut<F> {
    /// Creates a cut filter of `design` for the channels of `map`, and the knob of its cutoff.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_filter::{Cut, CutAlignment, CutDesign, FilterType, Order};
    /// use tutti_units::Hz;
    ///
    /// // Rumble removal: a high-pass of order 2 at 80 Hz.
    /// let two = CutAlignment::Butterworth(Order::new(2).unwrap());
    /// let design = CutDesign::new(FilterType::HighPass, two)?;
    /// let (_node, controls) = Cut::<f32>::new(ChannelMap::STEREO, design, Hz::new(80.0));
    /// controls.cutoff.store(Hz::new(120.0));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn new(map: ChannelMap, design: CutDesign, cutoff: Hz) -> (Self, CutControls) {
        let controls = CutControls {
            cutoff: Param::new(cutoff),
        };
        let node = Self {
            map,
            design,
            cutoff: controls.cutoff.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Cut<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let cutoff = Control::declare(
            &mut ports,
            self.cutoff.clone(),
            Offset::Octaves,
            cutoff_range(rate),
        );
        let out = ports.audio_output(self.map);
        let aim = CutAim {
            design: self.design,
            cutoff,
        };
        let runner = Runner::new(aim, rate, self.map.channels(), signal, out);
        ports.set_latency(runner.latency());
        Ok(ports.finish(runner))
    }
}

struct CutAim {
    design: CutDesign,
    cutoff: Control<Hz>,
}

impl<F: Float> Aim<F, 1> for CutAim {
    type Design = Series<SvfCoefficients<F>>;
    type Engine = SeriesFilter<SvfCoefficients<F>>;

    fn engine(&self, initial: &Self::Design, width: ChannelCount) -> Self::Engine {
        series_engine(initial, width)
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.cutoff.is_silent(inputs)
    }

    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 1] {
        [self.cutoff.value_at(inputs, frame)]
    }

    fn values(&self) -> [f64; 1] {
        [self.cutoff.value()]
    }

    fn design(&self, values: [f64; 1], rate: SampleRate) -> Self::Design {
        series(
            &self.design.design_clamped(Hz::new(values[0]), rate),
            SECTIONS,
        )
    }

    fn redesign(&self, values: [f64; 1], rate: SampleRate, into: &mut Self::Design) {
        write_series(&self.design.design_clamped(Hz::new(values[0]), rate), into);
    }
}
