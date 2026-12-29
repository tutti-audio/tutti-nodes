//! The graphic equalizer node.

use crate::design::{series, write_series};
use crate::runner::{Aim, Runner, series_engine};
use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_section::{MAX_GAIN, Series, SeriesFilter, SvfCoefficients};
use tutti_graph_controls::{Control, Ports};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Db, SampleRate};

pub use tutti_dsp_recursive_design::GraphicBands;

/// The most bands a graphic equalizer has: the thirty-one of a third-octave bank.
const MAX_BANDS: usize = 31;

/// The sliders of a [`GraphicEq`]: the gain of each band.
///
/// Clones are the same sliders, so any thread can have one. The node limits each gain to 200 dB
/// either way, after the control input has moved it.
#[derive(Clone, Debug, Controls)]
pub struct GraphicControls {
    /// The gain of each band in decibels, lowest first, as many as
    /// [`count`](GraphicBands::count). A control input adds to it.
    pub gains: Box<[Param<Db>]>,
}

/// A graphic equalizer: a slider for each of 10 octave bands or 31 third-octave bands.
///
/// The centres are the standard ISO 266 frequencies. Each band is a cookbook bell of the width
/// [`GraphicBands::q`], run by `tutti-dsp-recursive-design`. For a single adjustable band use
/// [`EqBand`](crate::EqBand).
///
/// # How loud it is
///
/// All sliders at 0 dB change nothing, and a band whose centre is not below Nyquist does nothing.
/// At its centre a band has nearly its own gain while its neighbours are at 0 dB; neighbours add to
/// it. The gains multiply, so many bands near the 200 dB limit can overflow `f32`, and the output
/// is then not finite.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio inputs 1 onwards | the gain control input of each band, lowest first, mono: decibels |
/// | audio output 0 | the equalized signal, with the signal's channels |
///
/// # Latency, tail and idle
///
/// There is no latency. With its inputs silent it rests once it has rung out, to 120 dB down.
///
/// # Changing the gains
///
/// Sliders and control inputs are read every [`GRID`](crate::GRID) frames (16), and the filter
/// glides there over 16 frames.
///
/// # Examples
///
/// Raising the 1 kHz slider by 6 dB doubles a 1 kHz tone:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_filter::{GraphicBands, GraphicEq};
/// use tutti_units::Db;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut eq, controls) = GraphicEq::<f32>::new(ChannelMap::MONO, GraphicBands::Octave);
/// controls.gains[5].store(Db::new(6.0)); // 31.5, 63, 125, 250, 500, then 1000 Hz
///
/// let mut rig = NodeRig::prepare(&mut eq, RenderConfig::default())?;
/// let signal = rig.declaration().audio_inputs().iter().next().unwrap().0;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// # let mut peak = 0.0f32;
/// for block in 0..10_u64 {
///     for (i, x) in rig.audio_input_mut(signal).plane_mut(0).iter_mut().take(480).enumerate() {
///         *x = (std::f32::consts::TAU * (block * 480 + i as u64) as f32 / 48.0).sin();
///     }
///     # let at = OutputFrame::new(Frame::new(block * 480), Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(480), at)?;
///     # if block == 9 { peak = rig.audio_output(out).plane(0)[..480].iter().fold(0.0, |p: f32, y| p.max(y.abs())); }
/// }
/// // The loudest sample of the last block.
/// assert!((peak - 1.995).abs() < 1e-2);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct GraphicEq<F> {
    map: ChannelMap,
    bands: GraphicBands,
    cells: GraphicControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> GraphicEq<F> {
    /// Creates a graphic equalizer of `bands` for the channels of `map`, all sliders at 0 dB.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_filter::{GraphicBands, GraphicEq};
    ///
    /// let (_node, controls) = GraphicEq::<f32>::new(ChannelMap::STEREO, GraphicBands::ThirdOctave);
    /// assert_eq!(controls.gains.len(), 31);
    /// ```
    #[must_use]
    pub fn new(map: ChannelMap, bands: GraphicBands) -> (Self, GraphicControls) {
        let controls = GraphicControls {
            gains: (0..bands.count()).map(|_| Param::new(Db::UNITY)).collect(),
        };
        let node = Self {
            map,
            bands,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for GraphicEq<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let gains = self
            .cells
            .gains
            .iter()
            .map(|cell| {
                Control::declare(
                    &mut ports,
                    cell.clone(),
                    Offset::Linear,
                    Db::new(-MAX_GAIN.get())..=MAX_GAIN,
                )
            })
            .collect();
        let out = ports.audio_output(self.map);
        let aim = GraphicAim {
            bands: self.bands,
            gains,
        };
        let runner = Runner::new(aim, rate, self.map.channels(), signal, out);
        ports.set_latency(runner.latency());
        Ok(ports.finish(runner))
    }
}

struct GraphicAim {
    bands: GraphicBands,
    gains: Vec<Control<Db>>,
}

impl<F: Float> Aim<F, MAX_BANDS> for GraphicAim {
    type Design = Series<SvfCoefficients<F>>;
    type Engine = SeriesFilter<SvfCoefficients<F>>;

    fn engine(&self, initial: &Self::Design, width: ChannelCount) -> Self::Engine {
        series_engine(initial, width)
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.gains.iter().all(|gain| gain.is_silent(inputs))
    }

    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; MAX_BANDS] {
        let mut values = [0.0; MAX_BANDS];
        for (value, gain) in values.iter_mut().zip(&self.gains) {
            *value = gain.value_at(inputs, frame);
        }
        values
    }

    fn values(&self) -> [f64; MAX_BANDS] {
        let mut values = [0.0; MAX_BANDS];
        for (value, gain) in values.iter_mut().zip(&self.gains) {
            *value = gain.value();
        }
        values
    }

    fn design(&self, values: [f64; MAX_BANDS], rate: SampleRate) -> Self::Design {
        let gains = values.map(Db::new);
        series(
            &self
                .bands
                .design_clamped(&gains[..self.bands.count()], rate),
            MAX_BANDS,
        )
    }

    fn redesign(&self, values: [f64; MAX_BANDS], rate: SampleRate, into: &mut Self::Design) {
        let gains = values.map(Db::new);
        write_series(
            &self
                .bands
                .design_clamped(&gains[..self.bands.count()], rate),
            into,
        );
    }
}
