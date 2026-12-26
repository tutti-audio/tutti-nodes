//! The cut filter node: a low-pass or a high-pass of a chosen family and order.

use crate::design::{cutoff_range, series, write_series};
use crate::runner::{Aim, Runner, series_engine};
use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_recursive_design::CutDesign;
use tutti_dsp_section::{Series, SeriesFilter, SvfCoefficients};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Hz, SampleRate};

/// The most sections a cut filter has: a Linkwitz-Riley filter of order 32.
const SECTIONS: usize = 16;

/// The cell an app writes to move a [`Cut`]; clones share it.
///
/// The cutoff is clamped to [`MIN_CUTOFF`](crate::MIN_CUTOFF) up to 0.499 of the sample rate,
/// where the filter reads it, after the control input has moved it; a cell keeps what was
/// written.
#[derive(Clone, Debug, Controls)]
pub struct CutControls {
    /// The cutoff: the corner of a Butterworth filter, the point where a Linkwitz-Riley filter is
    /// 6.02 dB down, the passband edge of a Chebyshev I or an elliptic filter and the stopband
    /// edge of a Chebyshev II filter. A control input moves it in octaves.
    pub cutoff: Param<Hz>,
}

/// A low-pass or a high-pass of tutti-dsp-recursive-design, of a family, an order and a width
/// chosen when it is built: Butterworth, Chebyshev I or II, elliptic or Linkwitz-Riley, run as
/// state-variable sections.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the cutoff control input, mono, an offset in octaves;
/// 3. audio output 0: the filtered signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Response
///
/// The gain at the cutoff is the design's own: `1 / sqrt 2` (3.01 dB down) for a Butterworth
/// filter of any order, `1 / 2` (6.02 dB down) for a Linkwitz-Riley filter, the ripple's decibels
/// down for a Chebyshev I or an elliptic filter, and the attenuation's for a Chebyshev II filter.
/// A low-pass has the gain 1 at DC (an even order of a Chebyshev I or an elliptic filter, the
/// ripple down) and a high-pass none. A Linkwitz-Riley low-pass and high-pass of an order whose
/// Butterworth half is even sum to a flat magnitude.
///
/// # Controls
///
/// The filter is aimed at every frame that is a multiple of [`GRID`](crate::GRID) (counted from frame 0 of the
/// graph's outputs, so the output does not depend on where the blocks were cut), at the cutoff at
/// that frame, and the dsp ramps its sections to it in [`GRID`](crate::GRID) frames. A control input that is
/// NaN or infinite at that frame moves nothing. The design is made again only when the cutoff
/// moved.
///
/// # Latency, tail and idle
///
/// The latency is none. With the signal and the control input silent for the filter's tail to 120
/// dB down (`SeriesFilter::tail`) the node reports idle and clears the filter's state in that call.
/// A write to a cell wakes a skipped node (`Processor::wakes`), so from that call on it plays as a
/// node called all along does.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_dsp_recursive_design::{CutAlignment, CutDesign, FilterType, Order};
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_filter::Cut;
/// use tutti_units::Hz;
///
/// let design = CutDesign::new(
///     FilterType::LowPass,
///     CutAlignment::Butterworth(Order::new(4).unwrap()),
/// )?;
/// let (mut filter, controls) = Cut::<f32>::new(ChannelMap::STEREO, design, Hz::new(2_000.0));
/// controls.cutoff.store(Hz::new(4_000.0));
/// let (declaration, _processor) = prepare_alone(&mut filter, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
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
    /// A cut filter of `design` over `map` at `cutoff`, and the cell that moves it.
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
