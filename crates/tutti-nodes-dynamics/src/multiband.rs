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
use tutti_graph_controls::{
    Choice, Control, ControlInputs, DesignedValues, Grid, LinearLaw, OctaveLaw, Ports, run_range,
};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param, Stepped};
use tutti_units::{Ballistics, CompressionRatio, Db, Hz, Samples, Seconds, Tail};

/// The frames between two reads of the cells and the control inputs of the ratios, and between two
/// solutions of a moving split.
const GRID: usize = 16;

/// The values of a band: its five controls, then its bypass and its solo as steps.
const BAND: usize = 7;

/// The values of the controls and settings: a split for each of at most `MAX_SPLITS` splits and
/// `BAND` for each of at most `MAX_SPLITS + 1` bands.
const VALUES: usize = MAX_SPLITS + BAND * (MAX_SPLITS + 1);

/// The knobs of one band of a [`Multiband`].
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct BandControls {
    /// The level above which the band is turned down, in dB. A control input adds dB.
    ///
    /// It is kept from -144 dB (silence) to 400 dB.
    pub threshold: Param<Db>,
    /// How hard the band is turned down. 1 does nothing, and it is never lower. A control input
    /// moves it in octaves.
    pub ratio: Param<CompressionRatio>,
    /// How fast the band's volume comes down, as a time constant. A control input moves it in
    /// octaves.
    /// It is never below 0.
    pub attack: Param<Seconds>,
    /// How fast it comes back, as a time constant. A control input moves it in octaves.
    /// It is never below 0.
    pub release: Param<Seconds>,
    /// A gain in dB added to the band afterwards, within 400 dB either way. A control input adds
    /// dB.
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
#[derive(Clone, Debug, Controls)]
pub struct MultibandControls {
    /// The frequencies where one band ends and the next begins, lowest first.
    ///
    /// There is one fewer than there are bands. A control input moves a split in octaves. A split
    /// is read from 1 Hz to 0.499 of the sample rate, and one that is not above the split before it
    /// is read as just above it.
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
/// # Latency, tail and idle
///
/// There is no latency. The node rests after silence, once the filters and every band's gain have
/// died away and any glide is over.
#[derive(Debug)]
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

/// What [`Multiband::prepare`](Node::prepare) refuses: a count of splits that does not make two to
/// six bands.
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

/// The ports and settings of one band.
struct BandPorts {
    threshold: Control<Db>,
    ratio: Control<CompressionRatio>,
    attack: Control<Seconds>,
    release: Control<Seconds>,
    makeup: Control<Db>,
    bypass: Choice<bool>,
    solo: Choice<bool>,
}

impl BandPorts {
    fn declare(ports: &mut Ports, cells: &BandControls) -> Self {
        let seconds = Seconds::ZERO..=Seconds::new(f64::MAX);
        Self {
            threshold: Control::declare(
                ports,
                cells.threshold.clone(),
                LinearLaw,
                Db::FLOOR..=MAX_THRESHOLD,
            ),
            ratio: Control::declare(
                ports,
                cells.ratio.clone(),
                OctaveLaw,
                CompressionRatio::MIN..=CompressionRatio::MAX,
            ),
            attack: Control::declare(ports, cells.attack.clone(), OctaveLaw, seconds.clone()),
            release: Control::declare(ports, cells.release.clone(), OctaveLaw, seconds),
            makeup: Control::declare(
                ports,
                cells.makeup.clone(),
                LinearLaw,
                -MAX_MAKEUP..=MAX_MAKEUP,
            ),
            bypass: ports.choice(cells.bypass.clone()),
            solo: ports.choice(cells.solo.clone()),
        }
    }

    /// Whether the five control inputs are silent in this block.
    fn is_silent<F: Float>(&self, inputs: &tutti_graph_node::AudioInputs<'_, '_, F>) -> bool {
        self.threshold.is_silent(inputs)
            && self.ratio.is_silent(inputs)
            && self.attack.is_silent(inputs)
            && self.release.is_silent(inputs)
            && self.makeup.is_silent(inputs)
    }

    /// The values at the cells, with nothing on the control inputs.
    fn values(&self) -> [f64; BAND] {
        [
            self.threshold.value(),
            self.ratio.value(),
            self.attack.value(),
            self.release.value(),
            self.makeup.value(),
            self.bypass.step(),
            self.solo.step(),
        ]
    }

    /// The control inputs of the four controls the dsp takes per frame, over `frames`.
    fn signals<'b, F: Float>(
        &self,
        inputs: &tutti_graph_node::AudioInputs<'_, 'b, F>,
        frames: core::ops::Range<usize>,
    ) -> DynamicsSignals<'b, F> {
        DynamicsSignals {
            threshold: self.threshold.modulation(inputs, frames.clone()),
            makeup: self.makeup.modulation(inputs, frames.clone()),
            attack: self.attack.modulation(inputs, frames.clone()),
            release: self.release.modulation(inputs, frames),
        }
    }

    /// The values the runner is aimed at: the cells', and the ratio where its control input has
    /// moved it at `frame`.
    fn values_at<F: Float>(
        &self,
        inputs: &tutti_graph_node::AudioInputs<'_, '_, F>,
        frame: usize,
    ) -> [f64; BAND] {
        [
            self.threshold.value(),
            self.ratio.value_at(inputs, frame),
            self.attack.value(),
            self.release.value(),
            self.makeup.value(),
            self.bypass.step(),
            self.solo.step(),
        ]
    }
}

/// The dsp controls of one band for its threshold, ratio, attack, release, makeup, bypass and solo.
fn runner_band(
    [threshold, ratio, attack, release, makeup, bypass, solo]: [f64; BAND],
) -> RunnerBand {
    let curve = CompressorCurve::clamped(
        Db::new(threshold),
        Some(CompressionRatio::clamped(ratio)),
        Db::UNITY,
    );
    let mut compressor = DynamicsControls::new(curve);
    compressor.times = Ballistics::clamped(Seconds::new(attack), Seconds::new(release));
    compressor.makeup = Db::new(makeup);
    RunnerBand {
        compressor,
        bypass: bool::from_step(bypass as u32),
        solo: bool::from_step(solo as u32),
    }
}

impl<F: Float> Node<F> for Multiband<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        if !(1..=MAX_SPLITS).contains(&self.splits.len()) {
            return Err(PrepareError::failed(SplitCountError {
                splits: self.splits.len(),
            }));
        }
        let design = CrossoverDesign::clamped(self.splits[0], &self.splits[1..], rate);
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let splits: Vec<Control<Hz>> = self
            .cells
            .splits
            .iter()
            .map(|cell| {
                Control::declare(
                    &mut ports,
                    cell.clone(),
                    OctaveLaw,
                    Hz::new((rate.get() / 2.0 * 0.998).min(1.0))
                        ..=Hz::new(rate.get() / 2.0 * 0.998),
                )
            })
            .collect();
        let bands: Vec<BandPorts> = self
            .cells
            .bands
            .iter()
            .map(|cells| BandPorts::declare(&mut ports, cells))
            .collect();
        let out = ports.audio_output(self.map);
        let multiband = Runner::new(
            self.map.channels(),
            design,
            GAIN_RAMP.to_samples_ceil(rate),
            Samples::new(GRID),
        )
        .map_err(PrepareError::failed)?;
        let mut designed = [0.0; VALUES];
        for (value, control) in designed.iter_mut().zip(&splits) {
            *value = control.value();
        }
        for (band, ports) in bands.iter().enumerate() {
            let at = splits.len() + BAND * band;
            designed[at..at + BAND].copy_from_slice(&ports.values());
        }
        let latency = multiband.latency();
        let mut processor = MultibandProcessor {
            multiband,
            rate,
            design,
            designed: DesignedValues::new(designed),
            idle: Idle::new(latency, Tail::Unknown),
            signal,
            splits,
            bands,
            out,
        };
        processor.retarget(&designed);
        processor.multiband.jump_to_target();
        ports.set_latency(latency);
        Ok(ports.finish(processor))
    }
}

struct MultibandProcessor<F: Float> {
    multiband: Runner<F>,
    rate: tutti_units::SampleRate,
    /// The splits the crossover is aimed at.
    design: CrossoverDesign,
    designed: DesignedValues<VALUES>,
    idle: Idle,
    signal: AudioInput,
    splits: Vec<Control<Hz>>,
    bands: Vec<BandPorts>,
    out: AudioOutput,
}

impl<F: Float> MultibandProcessor<F> {
    /// Aims the multiband at `values`: the splits then the five values of each band.
    fn retarget(&mut self, values: &[f64; VALUES]) {
        let count = self.splits.len();
        let mut hz = [Hz::new(0.0); MAX_SPLITS];
        for (split, &value) in hz.iter_mut().zip(values) {
            *split = Hz::new(value);
        }
        self.design = CrossoverDesign::clamped(hz[0], &hz[1..count], self.rate);
        let mut controls = RunnerControls::new(self.design);
        for (band, slot) in controls.bands.iter_mut().take(self.bands.len()).enumerate() {
            let at = count + BAND * band;
            *slot = runner_band(core::array::from_fn(|k| values[at + k]));
        }
        // The design has the band count the multiband was built with, the one thing it refuses.
        let _ = self.multiband.retarget(&controls);
    }

    /// The values of the cells, with nothing on the control inputs.
    fn rest(&self) -> [f64; VALUES] {
        let count = self.splits.len();
        let mut values = [0.0; VALUES];
        for (value, control) in values.iter_mut().zip(&self.splits) {
            *value = control.value();
        }
        for (band, ports) in self.bands.iter().enumerate() {
            let at = count + BAND * band;
            values[at..at + BAND].copy_from_slice(&ports.values());
        }
        values
    }
}

impl<F: Float> Processor<F> for MultibandProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        self.multiband.advance(self.idle.start_block(first, frames));
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.splits.iter().all(|split| split.is_silent(&inputs))
                && self.bands.iter().all(|band| band.is_silent(&inputs));
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            let count = self.splits.len();
            let controls = if self.splits.iter().all(|split| split.is_silent(&inputs))
                && self.bands.iter().all(|band| band.is_silent(&inputs))
            {
                ControlInputs::Silent
            } else {
                ControlInputs::Driven
            };
            for cell in Grid::new(GRID).reads(first, frames, controls) {
                let start = cell.range.start;
                if adding && start == 0 {
                    // The control inputs may move it from there: the cells first, and at once.
                    let rest = self.rest();
                    self.retarget(&rest);
                    self.multiband.jump_to_target();
                    self.designed = DesignedValues::new(rest);
                }
                if cell.on_grid {
                    let mut values = [0.0; VALUES];
                    for (value, control) in values.iter_mut().zip(&self.splits) {
                        *value = control.value();
                    }
                    for (band, ports) in self.bands.iter().enumerate() {
                        let at = count + BAND * band;
                        values[at..at + BAND].copy_from_slice(&ports.values_at(&inputs, start));
                    }
                    if self.designed.update(values) {
                        self.retarget(&values);
                    }
                }
                let range = cell.range;
                // A band the multiband was not built with is not read: the first band's signals
                // stand in for it. A split it has not takes a signal of zeros, which is not read and so
                // may be shorter than the stretch.
                let zeros = [F::ZERO; GRID];
                let mut splits = [Modulation {
                    law: Offset::Linear,
                    frames: &zeros[..],
                }; MAX_SPLITS];
                for (signal, split) in splits.iter_mut().zip(&self.splits) {
                    *signal = split.modulation(&inputs, range.clone());
                }
                let signals = MultibandSignals {
                    splits,
                    bands: core::array::from_fn(|band| {
                        let ports = self.bands.get(band).unwrap_or(&self.bands[0]);
                        ports.signals(&inputs, range.clone())
                    }),
                };
                run_range(&signal, &mut output, range, |block| {
                    self.multiband.process(signals, block)
                });
            }
        }
        if quiet {
            self.idle.set_tail(self.multiband.tail(Idle::FLOOR));
        }
        // The clear takes a makeup, bypass or solo ramp to its aim at once: it waits for the ramps.
        self.idle.set_ramping(self.multiband.is_ramping());
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.multiband,
            Runner::is_at_rest,
            // A reset would end a glide.
            |multiband| {
                if !multiband.is_ramping() {
                    multiband.reset();
                }
            },
        ) {
            io.report_idle();
        }
    }
}
