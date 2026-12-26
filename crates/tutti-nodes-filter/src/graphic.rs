//! The graphic equalizer node.

use crate::design::{series, write_series};
use crate::runner::{Aim, Runner, series_engine};
use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_section::{MAX_GAIN, Series, SeriesFilter, SvfCoefficients};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Db, SampleRate};

pub use tutti_dsp_recursive_design::GraphicBands;

/// The most bands a graphic equalizer has: the thirty-one of a third-octave bank.
const MAX_BANDS: usize = 31;

/// The cells an app writes to move a [`GraphicEq`]; clones share the cells.
///
/// Each gain is clamped to the dsp's `MAX_GAIN` (200 dB) either way, where the filter reads it,
/// after the control input has moved it; a cell keeps what was written.
#[derive(Clone, Debug, Controls)]
pub struct GraphicControls {
    /// The gain of each band, lowest band first, as many as the bank's
    /// [`count`](GraphicBands::count). A control input moves it linearly, in decibels.
    pub gains: Box<[Param<Db>]>,
}

/// A graphic equalizer over tutti-dsp-recursive-design's `GraphicBands`: one peaking bell for each
/// ISO 266 band of an octave or a third-octave bank, a gain each, of a width and a bank chosen when
/// it is built.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio inputs 1 up to the band count: the gain control input of each band, lowest band first,
///    mono, an offset added to the band's gain in decibels;
/// 3. audio output 0: the equalized signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Response
///
/// Each band is a cookbook bell of the quality factor [`GraphicBands::q`] at its nominal centre;
/// a bank whose gains are all 0 dB is the identity, and a band whose centre is not below Nyquist
/// is the identity. At its centre a band whose neighbours are at 0 dB has nearly its gain: the
/// neighbours' skirts add to it. The bands' gains multiply, so bands at or near `MAX_GAIN`
/// together can pass `f32`'s range, and an `f32` equalizer's output is then not finite.
///
/// # Controls
///
/// The bank is aimed at every frame that is a multiple of [`GRID`](crate::GRID) (counted from
/// frame 0 of the graph's outputs, so the output does not depend on where the blocks were cut), at
/// the gains each control has at that frame, and the dsp ramps to them in [`GRID`](crate::GRID)
/// frames. A control input that is NaN or infinite at that frame moves nothing. The design is made
/// again only when a gain moved.
///
/// # Latency, tail and idle
///
/// The latency is none. With the signal and every control input silent for the bank's tail to 120
/// dB down (`Filter::tail`) the node reports idle and clears the filter's state in that call.
/// A write to a cell wakes a skipped node (`Processor::wakes`), so from that call on it plays as a
/// node called all along does.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_filter::{GraphicBands, GraphicEq};
/// use tutti_units::Db;
///
/// let (mut eq, controls) = GraphicEq::<f32>::new(ChannelMap::STEREO, GraphicBands::Octave);
/// controls.gains[5].store(Db::new(6.0));
/// let (declaration, _processor) = prepare_alone(&mut eq, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 1 + 10);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct GraphicEq<F> {
    map: ChannelMap,
    bands: GraphicBands,
    cells: GraphicControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> GraphicEq<F> {
    /// A graphic equalizer of `bands` over `map` with every band at 0 dB, and the cells that move
    /// the gains.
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
