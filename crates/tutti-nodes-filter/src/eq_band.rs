//! The parametric equalizer band node.

use crate::eq::{Band, EqControls, declare};
use crate::runner::section_engine;
use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_section::{Filter, MAX_GAIN, Svf, SvfCoefficients};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_units::{Db, Hz, Q, SampleRate};

/// What an [`EqBand`] does to the signal around its frequency.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BandShape {
    /// A bell: the gain at the frequency, 1 far from it.
    Peak,
    /// A low shelf: the gain below the frequency, half the decibels at it, 1 far above.
    LowShelf,
    /// A high shelf: the gain above the frequency, half the decibels at it, 1 far below.
    HighShelf,
}

/// A parametric equalizer band over the state-variable designs of tutti-dsp-section, of a shape
/// and a width chosen when it is built.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the frequency control input, mono, an offset in octaves;
/// 3. audio input 2: the quality factor control input, mono, an offset added to the Q;
/// 4. audio input 3: the gain control input, mono, an offset added to the gain in decibels;
/// 5. audio output 0: the equalized signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Response
///
/// A [`Peak`](BandShape::Peak) has the gain `gain` at the frequency and 1 at DC; a
/// [`LowShelf`](BandShape::LowShelf) has the gain at DC and half of it, in decibels, at the
/// frequency; a [`HighShelf`](BandShape::HighShelf) has 1 at DC and half the decibels at the
/// frequency. A gain of 0 dB is the identity. The gain control is limited to the dsp's `MAX_GAIN`
/// (200 dB) either way; the ranges are those of [`EqControls`].
///
/// # Controls
///
/// The band is aimed at every frame that is a multiple of [`GRID`](crate::GRID) (counted from
/// frame 0 of the graph's outputs, so the output does not depend on where the blocks were cut), at
/// the value each control has at that frame, and the dsp ramps to it in [`GRID`](crate::GRID)
/// frames. A control input that is NaN or infinite at that frame moves nothing. The design is made
/// again only when a value it is made from moved.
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
/// use tutti_nodes_filter::{BandShape, EqBand};
/// use tutti_units::{Db, Hz, Q};
///
/// let (mut band, controls) = EqBand::<f32>::new(
///     ChannelMap::STEREO,
///     BandShape::Peak,
///     Hz::new(1_000.0),
///     Q::BUTTERWORTH,
///     Db::new(6.0),
/// );
/// controls.gain.store(Db::new(-3.0));
/// let (declaration, _processor) = prepare_alone(&mut band, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 4);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct EqBand<F> {
    map: ChannelMap,
    shape: BandShape,
    cells: EqControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> EqBand<F> {
    /// A band of `shape` over `map`, at `frequency`, `q` and `gain`, and the cells that move them.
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
