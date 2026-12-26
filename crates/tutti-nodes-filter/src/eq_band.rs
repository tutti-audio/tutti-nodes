//! The parametric equalizer band node.

use crate::eq::{Band, EqControls, declare};
use crate::runner::section_engine;
use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_section::{Filter, MAX_GAIN, Svf, SvfCoefficients};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_units::{Db, Hz, Q, SampleRate};

/// What an [`EqBand`] changes around its frequency.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BandShape {
    /// A bump or a dip: the gain at the frequency, none far from it.
    Peak,
    /// The gain below the frequency, half of it (in decibels) at it, none far above.
    LowShelf,
    /// The gain above the frequency, half of it (in decibels) at it, none far below.
    HighShelf,
}

/// One band of a parametric equalizer: a peak, a low shelf or a high shelf.
///
/// Chain several for a full equalizer. The designs are those of the Audio EQ Cookbook, run by
/// `tutti_dsp_section`. A [`Bell`](crate::Bell) keeps a peak's shape better near the top of the
/// spectrum, and [`GraphicEq`](crate::GraphicEq) has fixed sliders.
///
/// # Choosing the settings
///
/// A [`BandShape`] says which part changes. A gain of 0 dB changes nothing. The gain is limited to
/// 200 dB either way.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the frequency control input, mono: octaves to add |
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
/// Knobs and control inputs are read every [`GRID`](crate::GRID) frames (16), and the filter glides
/// there over 16 frames.
///
/// # Examples
///
/// A low shelf of 6 dB doubles a constant signal, which is as low as it gets:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_filter::{BandShape, EqBand};
/// use tutti_units::{Db, Hz, Q};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut band, _controls) = EqBand::<f32>::new(
///     ChannelMap::MONO,
///     BandShape::LowShelf,
///     Hz::new(1_000.0),
///     Q::BUTTERWORTH,
///     Db::new(6.0),
/// );
///
/// let mut rig = NodeRig::prepare(&mut band, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<4>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
/// // 6 dB is a factor of 10^(6/20), about 2.
/// assert!((rig.audio_output(out).plane(0)[511] - 1.995).abs() < 1e-2);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct EqBand<F> {
    map: ChannelMap,
    shape: BandShape,
    cells: EqControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> EqBand<F> {
    /// Creates a band of `shape` for the channels of `map`, and the knobs that move it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_filter::{BandShape, EqBand};
    /// use tutti_units::{Db, Hz, Q};
    ///
    /// let (_node, controls) = EqBand::<f32>::new(
    ///     ChannelMap::STEREO,
    ///     BandShape::Peak,
    ///     Hz::new(1_000.0),
    ///     Q::BUTTERWORTH,
    ///     Db::new(6.0),
    /// );
    /// controls.gain.store(Db::new(-3.0)); // now a gentle cut
    /// ```
    #[must_use]
    pub fn new(
        map: ChannelMap,
        shape: BandShape,
        frequency: Hz,
        q: Q,
        gain: Db,
    ) -> (Self, EqControls) {
        let controls = EqControls::new(frequency, q, gain);
        let node = Self {
            map,
            shape,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for EqBand<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let gain = Db::new(-MAX_GAIN.get())..=MAX_GAIN;
        Ok(declare(
            self.map,
            &self.cells,
            gain,
            Shaped(self.shape),
            cx.config().sample_rate(),
        ))
    }
}

struct Shaped(BandShape);

impl<F: Float> Band<F> for Shaped {
    type Design = SvfCoefficients<F>;
    type Engine = Filter<SvfCoefficients<F>>;

    fn engine(&self, initial: &SvfCoefficients<F>, width: ChannelCount) -> Self::Engine {
        section_engine(*initial, width)
    }

    fn design(&self, frequency: Hz, q: Q, gain: Db, rate: SampleRate) -> SvfCoefficients<F> {
        SvfCoefficients::from(match self.0 {
            BandShape::Peak => Svf::<F>::peaking_clamped(frequency, q, gain, rate),
            BandShape::LowShelf => Svf::<F>::low_shelf_clamped(frequency, q, gain, rate),
            BandShape::HighShelf => Svf::<F>::high_shelf_clamped(frequency, q, gain, rate),
        })
    }
}
