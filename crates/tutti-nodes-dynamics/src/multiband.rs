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
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{
    Control, ControlInputs, DesignedValues, Grid, Ports, Setting, run_range,
};
use tutti_nodes_idle::Idle;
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

/// The controls of one band of a [`Multiband`], the cells an app writes; clones share the cells.
///
/// Each cell is kept inside its range: the threshold from the level of silence (`Db::FLOOR`,
/// -144 dB) up to the dsp's `MAX_THRESHOLD`, the ratio from 1 up (with its control input), the times
/// from zero up and the makeup within the dsp's `MAX_MAKEUP` either way. What the other control
/// inputs add is bounded by the dsp's domain and not by these ranges. The bypass and the solo are
/// settings, read on the grid and with no control input.
#[derive(Clone, Debug, Controls)]
pub struct BandControls {
    /// The level above which the band is compressed, in dB. A control input adds dB.
    pub threshold: Param<Db>,
    /// The ratio, 1 (none) and up. A control input moves it in octaves: +1 doubles it.
    pub ratio: Param<CompressionRatio>,
    /// The time constant of the gain falling. A control input moves it in octaves.
    pub attack: Param<Seconds>,
    /// The time constant of the gain recovering. A control input moves it in octaves.
    pub release: Param<Seconds>,
    /// The gain added after the compression, in dB. A control input adds dB.
    pub makeup: Param<Db>,
    /// Whether the band passes as it is, with no compression and no makeup. The change ramps.
    pub bypass: Param<bool>,
    /// Whether the band is soloed: while any band is, only the soloed bands are in the output.
    /// The change ramps.
    pub solo: Param<bool>,
}

/// The cells an app writes to move a [`Multiband`]; clones share the cells.
#[derive(Clone, Debug, Controls)]
pub struct MultibandControls {
    /// The frequency of each split, lowest first: one fewer than there are bands. A control input
    /// moves it in octaves. A split is read from 1 Hz up to 0.499 of the sample rate and, where it
    /// is not above the one before it, just above that one (`CrossoverDesign::clamped`).
    pub splits: Vec<Param<Hz>>,
    /// The controls of each band, lowest first.
    pub bands: Vec<BandControls>,
}

/// A multiband compressor over tutti-dsp-dynamics, of a width and a number of bands chosen when it
/// is built: the signal is split into two to six bands by a Linkwitz-Riley crossover of order 4,
/// each band goes through a hard-knee compressor of its own, measuring its own band, and the bands
/// are summed.
///
/// With every band at no reduction and no makeup the bands sum to an all-pass of the input: the same
/// magnitude at every frequency with the crossover's phase.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. a control input each, mono, for the splits, lowest first, each an offset in octaves;
/// 3. a control input each, mono, for the threshold, the ratio, the attack, the release and the
///    makeup of band 0, then of band 1, and so on, in that order, each an offset in the unit
///    [`BandControls`] names;
/// 4. audio output 0: the compressed signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing. There is no side chain: each
/// band measures itself. The bypass and the solo of a band have no control input, since an offset
/// to a switch means nothing.
///
/// # Controls
///
/// The splits and the threshold, makeup and times of a band take their control inputs through the dsp
/// runner (`MultibandSignals`): the threshold, the makeup and the times at every frame, so an input
/// at audio rate acts per frame, and the splits at every 8th frame counted from the frame the node was
/// built at (frame 0 of the graph's outputs, for a node that was skipped or added late), so a split's
/// input acts from the next of those. The cells, bypasses and solos, and the control inputs of the
/// ratios, are read at every frame that is a multiple of 16 counted from frame 0 of the graph's
/// outputs, so the output does not depend on where the blocks were cut. With every control input silent
/// they are read once a block, at its first such frame, so a write made while a block renders is
/// heard from the next one on. A moved split cell ramps its
/// coefficients over 16 frames, a makeup cell over 5 ms, and a bypass or a solo over the dsp's gain
/// ramp. The design is made again only when a value moved.
/// A control input is never ramped: it is added to the control by the dsp runner, which keeps the sum
/// in its own domain, not in the range of the cell. A frame that is not finite moves nothing.
///
/// # Latency, tail and idle
///
/// There is no latency. With the signal and every control input silent for the dsp's
/// `Multiband::tail` to 120 dB down (the crossover's ring-out, read from the poles of its sections
/// and followed far enough that the sum of the bands with their makeup is under that floor, then
/// the bands' gains coming to rest; no figure while a split moves) the node reports idle and clears
/// the crossover and the compressors in that call; while a makeup, a bypass or a solo ramps
/// (`Multiband::is_ramping`) it neither clears nor reports, since the clear would end the ramp. One
/// that is at rest before then (`Multiband::is_at_rest`), as one that has heard nothing is, reports
/// at once. A write to a cell wakes a skipped node (`Processor::wakes`), which moves the splits and
/// the bands' ramps on by the frames skipped (`Multiband::advance`) before it reads the cell, so
/// from that call on it plays as a node called all along does.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_dynamics::Multiband;
/// use tutti_units::Hz;
///
/// let (mut multiband, controls) =
///     Multiband::<f32>::new(ChannelMap::STEREO, &[Hz::new(200.0), Hz::new(2_000.0)]);
/// assert_eq!(controls.bands.len(), 3);
/// let (declaration, _processor) = prepare_alone(&mut multiband, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 1 + 2 + 3 * 5);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Multiband<F> {
    map: ChannelMap,
    splits: Vec<Hz>,
    cells: MultibandControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Multiband<F> {
    /// A multiband compressor over `map` with a split at each of `splits` (a band more than there are
    /// splits), every band at -18 dB, 4:1, 10 ms, 100 ms and no makeup, and the cells that move
    /// them.
    ///
    /// [`prepare`](Node::prepare) refuses no splits and more than five; a split anywhere else is
    /// moved into the crossover's range where it is read.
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
    bypass: Setting<bool>,
    solo: Setting<bool>,
}

impl BandPorts {
    fn declare(ports: &mut Ports, cells: &BandControls) -> Self {
        let seconds = Seconds::ZERO..=Seconds::new(f64::MAX);
        Self {
            threshold: Control::declare(
                ports,
                cells.threshold.clone(),
                Offset::Linear,
                Db::FLOOR..=MAX_THRESHOLD,
            ),
            ratio: Control::declare(
                ports,
                cells.ratio.clone(),
                Offset::Octaves,
                CompressionRatio::MIN..=CompressionRatio::MAX,
            ),
            attack: Control::declare(
                ports,
                cells.attack.clone(),
                Offset::Octaves,
                seconds.clone(),
            ),
            release: Control::declare(ports, cells.release.clone(), Offset::Octaves, seconds),
            makeup: Control::declare(
                ports,
                cells.makeup.clone(),
                Offset::Linear,
                -MAX_MAKEUP..=MAX_MAKEUP,
            ),
            bypass: ports.setting(cells.bypass.clone()),
            solo: ports.setting(cells.solo.clone()),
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
                    Offset::Octaves,
                    Hz::new(1.0)..=Hz::new(rate.get() / 2.0 * 0.998),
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
        let mut processor = MultibandProcessor {
            multiband,
            rate,
            design,
            designed: DesignedValues::new(designed),
            idle: Idle::new(Tail::Unknown),
            signal,
            splits,
            bands,
            out,
        };
        processor.retarget(&designed);
        processor.multiband.jump_to_target();
        ports.set_latency(processor.multiband.latency());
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
            Runner::reset,
        ) {
            io.report_idle();
        }
    }
}
