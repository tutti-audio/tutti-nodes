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

/// A peak or dip in the spectrum that keeps its shape close to the top frequencies.
///
/// It is *matched*: its gain at DC, at the centre and at Nyquist (half the sample rate) equals that
/// of the analog bell it models. A digital [`EqBand`](crate::EqBand) squeezes near Nyquist. It runs
/// `tutti-dsp-recursive-design`'s `MatchedBell`.
///
/// # Choosing the settings
///
/// The gain is the boost or cut at the centre, from -120 to 120 dB; 0 dB changes nothing. The gain
/// at DC is 1.
///
/// A very low centre with a very high `Q` and a large gain together cannot be designed. The bell
/// then keeps the design it has.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the centre control input, mono: octaves to add |
/// | audio input 2 | the `Q` control input, mono: what to add to `Q` |
/// | audio input 3 | the gain control input, mono: decibels to add |
/// | audio output 0 | the equalized signal, with the signal's channels |
///
/// # Latency, tail and idle
///
/// There is no latency. With its inputs silent it rests once it has rung out, to 120 dB down.
///
/// # Changing the controls
///
/// As for [`EqBand`](crate::EqBand): read every [`GRID`](crate::GRID) frames, with a glide.
///
/// # Examples
///
/// A 6 dB bell at 1 kHz doubles a 1 kHz tone:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_filter::Bell;
/// use tutti_units::{Db, Hz, Q};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut bell, _controls) =
///     Bell::<f32>::new(ChannelMap::MONO, Hz::new(1_000.0), Q::BUTTERWORTH, Db::new(6.0));
///
/// let mut rig = NodeRig::prepare(&mut bell, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<4>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// // 1 kHz at 48 kHz: 48 samples a cycle.
/// for (n, x) in rig.audio_input_mut(signal).plane_mut(0).iter_mut().enumerate() {
///     *x = (std::f32::consts::TAU * n as f32 / 48.0).sin();
/// }
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(480), start)?;
/// let peak = rig.audio_output(out).plane(0)[240..480].iter().fold(0.0f32, |p, y| p.max(y.abs()));
/// assert!((peak - 1.995).abs() < 1e-2); // 6 dB
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Bell<F> {
    map: ChannelMap,
    cells: EqControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Bell<F> {
    /// Creates a bell for the channels of `map`, and the knobs that move it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_filter::Bell;
    /// use tutti_units::{Db, Hz, Q};
    ///
    /// let (_node, controls) =
    ///     Bell::<f32>::new(ChannelMap::MONO, Hz::new(8_000.0), Q::BUTTERWORTH, Db::new(12.0));
    /// controls.frequency.store(Hz::new(10_000.0));
    /// ```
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
