//! The multiband compressor node.

use core::fmt;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::{
    BandControls as RunnerBand, CompressorCurve, DynamicsControls, DynamicsSignals, GAIN_RAMP,
    MAX_MAKEUP, MAX_THRESHOLD, Multiband as Runner, MultibandControls as RunnerControls,
    MultibandSignals,
};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_recursive_design::{CrossoverDesign, MAX_SPLITS};
use tutti_graph_node::{PrepareError, RenderConfig};
use tutti_nodes_effect::{AudioEffect, AudioEffectNode, BlockPart, EffectControls};
use tutti_param::{Controls, Param};
use tutti_units::{Ballistics, CompressionRatio, Db, Hz, SampleRate, Samples, Seconds};

/// The frames between two reads of the cells and the control inputs of the ratios, and between two
/// solutions of a moving split.
const GRID: usize = 16;

/// The knobs of one band of a [`Multiband`].
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls, EffectControls)]
pub struct BandControls {
    /// The level above which the band is turned down, in dB. A control input adds dB.
    ///
    /// It is kept from -144 dB (silence) to 400 dB.
    #[control(Linear, Db::FLOOR..=MAX_THRESHOLD, per_frame)]
    pub threshold: Param<Db>,
    /// How hard the band is turned down. 1 does nothing, and it is never lower. A control input
    /// moves it in octaves.
    #[control(Octaves, CompressionRatio::MIN..=CompressionRatio::MAX)]
    pub ratio: Param<CompressionRatio>,
    /// How fast the band's volume comes down, as a time constant. A control input moves it in
    /// octaves.
    /// It is never below 0.
    #[control(Octaves, Seconds::ZERO..=Seconds::new(f64::MAX), per_frame)]
    pub attack: Param<Seconds>,
    /// How fast it comes back, as a time constant. A control input moves it in octaves.
    /// It is never below 0.
    #[control(Octaves, Seconds::ZERO..=Seconds::new(f64::MAX), per_frame)]
    pub release: Param<Seconds>,
    /// A gain in dB added to the band afterwards, within 400 dB either way. A control input adds
    /// dB.
    #[control(Linear, -MAX_MAKEUP..=MAX_MAKEUP, per_frame)]
    pub makeup: Param<Db>,
    /// Passes the band as it is, with no compression and no makeup. The change glides.
    ///
    /// It has no control input, as adding to a switch means nothing.
    pub bypass: Param<bool>,
    /// Plays only the soloed bands, while any band is soloed. The change glides.
    ///
    /// It has no control input.
    pub solo: Param<bool>,
}

/// The knobs of a [`Multiband`].
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls, EffectControls)]
pub struct MultibandControls {
    /// The frequencies where one band ends and the next begins, lowest first.
    ///
    /// There is one fewer than there are bands. A control input moves a split in octaves. A split
    /// is read from 1 Hz to 0.499 of the sample rate, and one that is not above the split before it
    /// is read as just above it.
    #[control(
        Octaves,
        Hz::new(1.0)..=Hz::new(rate.get() / 2.0 * 0.998),
        per_frame
    )]
    pub splits: Vec<Param<Hz>>,
    /// The knobs of each band, lowest first.
    pub bands: Vec<BandControls>,
}

/// A compressor for each of several frequency ranges.
///
/// A plain compressor turns everything down when a kick drum is loud. This one splits the sound
/// into two to six bands at frequencies you choose, so only the loud band is turned down, and adds
/// the bands back together.
///
/// Each band starts at -18 dB, 4:1, an attack of 10 ms, a release of 100 ms and no makeup.
///
/// # Examples
///
/// A constant signal is all in the lowest band. Its compressor alone turns it down, here by 15 dB:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_dynamics::Multiband;
/// use tutti_units::{Db, Hz, Seconds};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// // Split at 200 Hz and 2 kHz: low, middle and high.
/// let splits = [Hz::new(200.0), Hz::new(2_000.0)];
/// let (mut multiband, knobs) = Multiband::<f32>::new(ChannelMap::MONO, &splits);
/// assert_eq!(knobs.bands.len(), 3);
/// let low = &knobs.bands[0];
/// low.threshold.store(Db::new(-20.0));
/// low.release.store(Seconds::new(0.01));
///
/// let mut rig = NodeRig::prepare(&mut multiband, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<18>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
/// for block in 0..40 {
/// #     let start = OutputFrame::new(Frame::new(block * 512), Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(512), start)?;
/// }
///
/// assert!((rig.audio_output(out).plane(0)[511] - 0.178).abs() < 0.002);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// For bands numbered from 0:
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | then | a mono control input for each split, lowest first |
/// | then | for each band in turn: threshold, ratio, attack, release, makeup |
/// | audio output 0 | the result, with the signal's channels |
///
/// There is no side-chain: each band listens to itself.
///
/// # The bands added together
///
/// With no band turned down and no makeup, every frequency comes out at its own level. The timing
/// between frequencies (the phase) is changed by the split filters, a fourth-order Linkwitz-Riley
/// crossover. Such a filter is called an *all-pass*.
///
/// # Changing settings while it plays
///
/// The threshold, makeup and time inputs act at every sample, the ratio inputs every 16, and the
/// split inputs every 8. With nothing on any control input, the knobs are read once a block. A new
/// split glides over 16 samples, makeup over 5 ms, and bypass and solo over 5 ms.
/// So, with no control input in use, a value stored while a block is computed is heard from the
/// next block.
///
/// The 8-sample points are counted from when the node was built, or from the graph's first sample
/// for a node that rested or was added while playing.
///
/// A value written while the node plays is heard from a point of the 16-frame grid, counted from
/// the graph's first frame: in a block that begins between two points, from the next of them and
/// not from the block's start.
///
/// # Latency, tail and idle
///
/// There is no latency. The node rests after silence, once the filters and every band's gain have
/// died away and any glide is over.
#[derive(Debug, AudioEffectNode)]
pub struct Multiband<F> {
    map: ChannelMap,
    splits: Vec<Hz>,
    cells: MultibandControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Multiband<F> {
    /// Creates a multiband compressor with a split at each of `splits`, and the knobs that move it.
    ///
    /// There is one band more than there are splits. Give one to five splits, lowest first: the
    /// graph refuses any other number when the node is added. A split out of range is moved into
    /// it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_dynamics::Multiband;
    /// # use tutti_graph_node::{RenderConfig, testing::prepare_alone};
    ///
    /// let (mut none, _knobs) = Multiband::<f32>::new(ChannelMap::MONO, &[]);
    /// assert!(prepare_alone(&mut none, &RenderConfig::default()).is_err());
    /// ```
    #[must_use]
    pub fn new(map: ChannelMap, splits: &[Hz]) -> (Self, MultibandControls) {
        let band = || BandControls {
            threshold: Param::new(Db::new(-18.0)),
            ratio: Param::new(CompressionRatio::clamped(4.0)),
            attack: Param::new(Seconds::new(0.01)),
            release: Param::new(Seconds::new(0.1)),
            makeup: Param::new(Db::new(0.0)),
            bypass: Param::new(false),
            solo: Param::new(false),
        };
        let controls = MultibandControls {
            splits: splits.iter().map(|&hz| Param::new(hz)).collect(),
            bands: (0..=splits.len()).map(|_| band()).collect(),
        };
        let node = Self {
            map,
            splits: splits.to_vec(),
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// What [`Multiband::prepare`](tutti_graph_node::Node::prepare) refuses: a count of
/// splits that does not make two to six bands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SplitCountError {
    splits: usize,
}

impl fmt::Display for SplitCountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} splits: 1 to {MAX_SPLITS} are supported (two to six bands)",
            self.splits
        )
    }
}

impl core::error::Error for SplitCountError {}

/// The sound of a [`Multiband`].
#[doc(hidden)]
#[derive(Debug)]
pub struct MultibandEffect {
    rate: SampleRate,
}

fn runner_band(values: &BandControlsValues) -> RunnerBand {
    let curve = CompressorCurve::clamped(values.threshold, Some(values.ratio), Db::UNITY);
    let mut compressor = DynamicsControls::new(curve);
    compressor.times = Ballistics::clamped(values.attack, values.release);
    compressor.makeup = values.makeup;
    RunnerBand {
        compressor,
        bypass: values.bypass,
        solo: values.solo,
    }
}

impl<F: Float> AudioEffect<F> for MultibandEffect {
    type Controls = MultibandControls;
    type State = Runner<F>;

    fn set_controls(&mut self, multiband: &mut Runner<F>, values: &MultibandControlsValues) {
        let design = CrossoverDesign::clamped(values.splits[0], &values.splits[1..], self.rate);
        let mut controls = RunnerControls::new(design);
        for (band, values) in controls.bands.iter_mut().zip(&values.bands) {
            *band = runner_band(values);
        }
        // The design has the band count the multiband was built with, the one thing it refuses.
        let _ = multiband.retarget(&controls);
    }

    fn process(
        &mut self,
        multiband: &mut Runner<F>,
        part: BlockPart<'_, '_, '_, F, MultibandControls>,
    ) {
        let modulation = part.modulation();
        // A band the multiband was not built with is not read: the first band's signals stand in
        // for it. A split it has not takes a signal of zeros, which is not read and so may be
        // shorter than the part.
        let zeros = [F::ZERO; GRID];
        let mut splits = [Modulation {
            law: Offset::Linear,
            frames: &zeros[..],
        }; MAX_SPLITS];
        for (index, split) in splits.iter_mut().enumerate().take(modulation.splits.len()) {
            *split = modulation.splits.get(index);
        }
        let signals = MultibandSignals {
            splits,
            bands: core::array::from_fn(|band| {
                let built = if band < modulation.bands.len() {
                    band
                } else {
                    0
                };
                let band = modulation.bands.get(built);
                DynamicsSignals {
                    threshold: band.threshold,
                    makeup: band.makeup,
                    attack: band.attack,
                    release: band.release,
                }
            }),
        };
        part.run(|block, _| multiband.process(signals, block));
    }
}

impl<F: Float> AudioEffectNode<F> for Multiband<F> {
    type Effect = MultibandEffect;

    fn controls(&self) -> MultibandControls {
        self.cells.clone()
    }

    fn input_channels(&self) -> ChannelMap {
        self.map
    }

    fn output_channels(&self) -> ChannelMap {
        self.map
    }

    fn new_effect(
        &self,
        config: &RenderConfig,
    ) -> Result<(MultibandEffect, Runner<F>), PrepareError> {
        let rate = config.sample_rate();
        if !(1..=MAX_SPLITS).contains(&self.splits.len()) {
            return Err(PrepareError::failed(SplitCountError {
                splits: self.splits.len(),
            }));
        }
        let design = CrossoverDesign::clamped(self.splits[0], &self.splits[1..], rate);
        let multiband = Runner::new(
            self.map.channels(),
            design,
            GAIN_RAMP.to_samples_ceil(rate),
            Samples::new(GRID),
        )
        .map_err(PrepareError::failed)?;
        Ok((MultibandEffect { rate }, multiband))
    }
}
