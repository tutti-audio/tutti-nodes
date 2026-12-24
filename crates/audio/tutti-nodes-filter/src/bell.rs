//! The matched bell node.

use crate::design::{series, write_series};
use crate::eq::{Band, EqControls, declare};
use crate::runner::series_engine;
use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_recursive_design::{BellGain, MatchedBell};
use tutti_dsp_section::{Series, SeriesFilter, SvfCoefficients};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_units::{Db, Hz, Q, SampleRate};

/// A peaking bell whose gain at DC, at the centre and at Nyquist matches the analog bell it models
/// (tutti-dsp-recursive-design's `MatchedBell`), of a width chosen when it is built.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the centre control input, mono, an offset in octaves;
/// 3. audio input 2: the quality factor control input, mono, an offset added to the Q;
/// 4. audio input 3: the gain control input, mono, an offset added to the gain in decibels;
/// 5. audio output 0: the equalized signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Response
///
/// The gain at the centre is `gain` decibels (a boost for a positive gain, a cut for a negative
/// one) and the gain at DC is 1. A gain of 0 dB is the identity. The gain control is limited to
/// -120 up to 120 dB, the range of the dsp's `BellGain`; the ranges are those of [`EqControls`].
/// The dsp refuses a bell whose poles are too close to the unit circle for the centre, the Q and
/// the gain together (a low centre with a high Q and a large gain): the bell then keeps the
/// design it has.
///
/// # Controls
///
/// As for [`EqBand`](crate::EqBand): the bell is aimed every [`GRID`](crate::GRID) frames, at the
/// value each control has at that frame.
///
/// # Latency, tail and idle
///
/// The latency is none. With the signal and the three control inputs silent for the filter's tail
/// to 120 dB down (`Filter::tail`) the node reports idle and clears the filter's state in that
/// call.
/// A write to a cell wakes a skipped node (`Processor::wakes`), so from that call on it plays as a
/// node called all along does.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_filter::Bell;
/// use tutti_units::{Db, Hz, Q};
///
/// let (mut bell, _controls) =
///     Bell::<f32>::new(ChannelMap::MONO, Hz::new(8_000.0), Q::BUTTERWORTH, Db::new(12.0));
/// let (declaration, _processor) = prepare_alone(&mut bell, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_outputs().len(), 1);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Bell<F> {
    map: ChannelMap,
    cells: EqControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Bell<F> {
    /// A bell over `map`, at `centre`, `q` and `gain`, and the cells that move them.
    #[must_use]
    pub fn new(map: ChannelMap, centre: Hz, q: Q, gain: Db) -> (Self, EqControls) {
        let controls = EqControls::new(centre, q, gain);
        let node = Self {
            map,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Bell<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let gain = Db::from(BellGain::MIN)..=Db::from(BellGain::MAX);
        Ok(declare(
            self.map,
            &self.cells,
            gain,
            Matched,
            cx.config().sample_rate(),
        ))
    }
}

struct Matched;

impl<F: Float> Band<F> for Matched {
    type Design = Series<SvfCoefficients<F>>;
    type Engine = SeriesFilter<SvfCoefficients<F>>;

    fn engine(&self, initial: &Self::Design, width: ChannelCount) -> Self::Engine {
        series_engine(initial, width)
    }

    fn design(&self, centre: Hz, q: Q, gain: Db, rate: SampleRate) -> Self::Design {
        let gain = BellGain::clamped(gain.get());
        series(&MatchedBell::new(q, gain).design_clamped(centre, rate), 1)
    }

    fn redesign(&self, centre: Hz, q: Q, gain: Db, rate: SampleRate, into: &mut Self::Design) {
        let gain = BellGain::clamped(gain.get());
        write_series(
            &MatchedBell::new(q, gain).design_clamped(centre, rate),
            into,
        );
    }
}
