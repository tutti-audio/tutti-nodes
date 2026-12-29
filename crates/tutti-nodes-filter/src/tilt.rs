//! The tilt equalizer node.

use crate::design::{cutoff_range, series, write_series};
use crate::runner::{Aim, Runner, series_engine};
use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_recursive_design::Tilt as Design;
use tutti_dsp_section::{MAX_GAIN, Series, SeriesFilter, SvfCoefficients};
use tutti_graph_controls::{Control, Ports};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Db, Hz, SampleRate};

/// The knobs of a [`Tilt`]: the pivot and the amount.
///
/// Clones are the same knobs, so any thread can have one. The node limits the centre to
/// [`MIN_CUTOFF`](crate::MIN_CUTOFF) up to 0.499 of the sample rate, and the gain to 200 dB either
/// way, after the control input has moved them.
#[derive(Clone, Debug, Controls)]
pub struct TiltControls {
    /// The pivot, where the level does not change. A control input moves it in octaves.
    pub centre: Param<Hz>,
    /// The difference between the two ends, in decibels. A control input adds to it.
    ///
    /// The low end moves by half of it one way and the high end by half the other way.
    pub gain: Param<Db>,
}

/// Makes a sound brighter or darker with one knob, around a centre frequency.
///
/// A positive gain raises the highs and lowers the lows; a negative one does the opposite. It is a
/// first-order shelf from `tutti-dsp-recursive-design`.
///
/// # How loud it is
///
/// The level is unchanged at the centre. It is `-gain / 2` dB at DC and `+gain / 2` dB at Nyquist
/// (half the sample rate). A gain of 0 dB changes nothing.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the centre control input, mono: octaves to add |
/// | audio input 2 | the gain control input, mono: decibels to add |
/// | audio output 0 | the equalized signal, with the signal's channels |
///
/// # Latency, tail and idle
///
/// There is no latency. With its inputs silent it rests once it has rung out, to 120 dB down.
///
/// # Changing the controls
///
/// Knobs and control inputs are read every [`GRID`](crate::GRID) frames (16), and the filter glides
/// there over 16 frames.
///
/// # Examples
///
/// With 6 dB of tilt a constant signal is 3 dB quieter:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_filter::Tilt;
/// use tutti_units::{Db, Hz};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut tilt, _controls) = Tilt::<f32>::new(ChannelMap::MONO, Hz::new(1_000.0), Db::new(6.0));
///
/// let mut rig = NodeRig::prepare(&mut tilt, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<3>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
/// assert!((rig.audio_output(out).plane(0)[511] - 0.708).abs() < 1e-3); // -3 dB
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Tilt<F> {
    map: ChannelMap,
    cells: TiltControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Tilt<F> {
    /// Creates a tilt for the channels of `map`, and the knobs that move it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_filter::Tilt;
    /// use tutti_units::{Db, Hz};
    ///
    /// let (_node, controls) = Tilt::<f32>::new(ChannelMap::STEREO, Hz::new(1_000.0), Db::new(6.0));
    /// controls.gain.store(Db::new(-6.0)); // darker instead
    /// ```
    #[must_use]
    pub fn new(map: ChannelMap, centre: Hz, gain: Db) -> (Self, TiltControls) {
        let controls = TiltControls {
            centre: Param::new(centre),
            gain: Param::new(gain),
        };
        let node = Self {
            map,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Tilt<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let aim = TiltAim {
            centre: Control::declare(
                &mut ports,
                self.cells.centre.clone(),
                Offset::Octaves,
                cutoff_range(rate),
            ),
            gain: Control::declare(
                &mut ports,
                self.cells.gain.clone(),
                Offset::Linear,
                Db::new(-MAX_GAIN.get())..=MAX_GAIN,
            ),
        };
        let out = ports.audio_output(self.map);
        let runner = Runner::new(aim, rate, self.map.channels(), signal, out);
        ports.set_latency(runner.latency());
        Ok(ports.finish(runner))
    }
}

struct TiltAim {
    centre: Control<Hz>,
    gain: Control<Db>,
}

impl<F: Float> Aim<F, 2> for TiltAim {
    type Design = Series<SvfCoefficients<F>>;
    type Engine = SeriesFilter<SvfCoefficients<F>>;

    fn engine(&self, initial: &Self::Design, width: ChannelCount) -> Self::Engine {
        series_engine(initial, width)
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.centre.is_silent(inputs) && self.gain.is_silent(inputs)
    }

    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 2] {
        [
            self.centre.value_at(inputs, frame),
            self.gain.value_at(inputs, frame),
        ]
    }

    fn values(&self) -> [f64; 2] {
        [self.centre.value(), self.gain.value()]
    }

    fn design(&self, values: [f64; 2], rate: SampleRate) -> Self::Design {
        series(
            &Design::new(Db::new(values[1])).design_clamped(Hz::new(values[0]), rate),
            1,
        )
    }

    fn redesign(&self, values: [f64; 2], rate: SampleRate, into: &mut Self::Design) {
        write_series(
            &Design::new(Db::new(values[1])).design_clamped(Hz::new(values[0]), rate),
            into,
        );
    }
}
