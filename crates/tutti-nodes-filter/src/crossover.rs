//! The Linkwitz-Riley crossover node: one signal in, one output for each band.

use crate::design::{GRID, cutoff_range};
use core::fmt;
use core::marker::PhantomData;
use tutti_buffers::{Block, ChannelCount, ChannelMap, Float, PlanesBuf};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_recursive_design::{Crossover as Dsp, CrossoverDesign, CrossoverSignals, MAX_SPLITS};
use tutti_graph_controls::{Control, DesignedValues, Grid, OctaveLaw, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Hz, Latency, SampleRate, Samples, Tail};

/// How much higher than the split before it a split reads at least: 1 percent.
const SPACING: f64 = 1.01;

/// The knobs of a [`Crossover`]: the frequency of each split.
///
/// Clones are the same knobs, so any thread can have one.
///
/// The node limits each split to [`MIN_CUTOFF`](crate::MIN_CUTOFF) up to 0.499 of the sample rate,
/// and keeps each at least 1 percent above the one before. A split that would be too low is read
/// just above its neighbour, and splits past the top just below it. A knob keeps what you wrote.
#[derive(Clone, Debug, Controls)]
pub struct CrossoverControls {
    /// The frequency of each split, lowest first. A control input moves it in octaves.
    ///
    /// What a control input adds keeps the splits at least 0.1 percent apart.
    pub splits: Box<[Param<Hz>]>,
}

/// The error of [`Crossover::new`]: not 1 to 5 splits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SplitCountError {
    splits: usize,
}

impl SplitCountError {
    /// Returns the number of splits that was refused.
    #[must_use]
    pub const fn splits(&self) -> usize {
        self.splits
    }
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

/// Splits a signal into two to six bands by frequency, one output for each.
///
/// Use it to process the lows, mids and highs apart, as a multiband compressor does. It is a
/// *Linkwitz-Riley* crossover of order 4 from `tutti-dsp-recursive-design`: the bands add back up
/// to the same level at every frequency.
///
/// # How loud each band is
///
/// Each split is a low-pass and a high-pass that are both 6.02 dB down (a gain of 0.5) at the split
/// and in step there, so they sum to a flat level. Every band also passes through the all-pass of
/// the splits above it, so all bands together sum flat too. The sum has its phase shifted (an
/// all-pass), and is not a delayed copy of the input. The lowest band has the gain 1 at DC and the
/// others none.
///
/// # Ports
///
/// With `n` splits there are `n + 1` bands:
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio inputs 1 to `n` | the control input of each split, lowest first, mono: octaves |
/// | audio outputs 0 to `n` | the bands, lowest first, each with the signal's channels |
///
/// A graph's `connect_audio` from this node wires output 0, the lowest band, alone. Wire the others
/// with `connect`.
///
/// # Latency, tail and idle
///
/// There is no latency. With its inputs silent it rests once every band has rung out, to 120 dB
/// down, or once every value inside it is 0. Preparing it allocates a buffer of the largest block.
///
/// # Changing the splits
///
/// The knobs are read every [`GRID`] frames (16), and the splits glide there over 16
/// frames. The control inputs are read every 8 frames, counted from frame 0 of the graph's outputs,
/// and do not glide.
///
/// # Examples
///
/// A constant signal is at 0 Hz, so it comes out of the lowest band only:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_filter::Crossover;
/// use tutti_units::Hz;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// // Three bands: below 300 Hz, 300 Hz to 3 kHz, and above.
/// let (mut crossover, _controls) =
///     Crossover::<f32>::new(ChannelMap::MONO, &[Hz::new(300.0), Hz::new(3_000.0)])?;
///
/// let mut rig = NodeRig::prepare(&mut crossover, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<3>()?;
/// let [low, mid, high] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
/// for (band, level) in [(low, 1.0), (mid, 0.0), (high, 0.0)] {
///     assert!((rig.audio_output(band).plane(0)[511] - level).abs() < 1e-3);
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Crossover<F> {
    map: ChannelMap,
    cells: CrossoverControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Crossover<F> {
    /// Creates a crossover for the channels of `map`, with a split at each of `frequencies`, and
    /// the knobs that move them.
    ///
    /// # Errors
    ///
    /// Returns [`SplitCountError`] for no split or more than five.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_filter::Crossover;
    /// use tutti_units::Hz;
    ///
    /// let (_node, controls) = Crossover::<f32>::new(ChannelMap::STEREO, &[Hz::new(1_000.0)])?;
    /// controls.splits[0].store(Hz::new(800.0));
    /// assert!(Crossover::<f32>::new(ChannelMap::STEREO, &[]).is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn new(
        map: ChannelMap,
        frequencies: &[Hz],
    ) -> Result<(Self, CrossoverControls), SplitCountError> {
        if !(1..=MAX_SPLITS).contains(&frequencies.len()) {
            return Err(SplitCountError {
                splits: frequencies.len(),
            });
        }
        let controls = CrossoverControls {
            splits: frequencies.iter().map(|&f| Param::new(f)).collect(),
        };
        let node = Self {
            map,
            cells: controls.clone(),
            float: PhantomData,
        };
        Ok((node, controls))
    }
}

impl<F: Float> Node<F> for Crossover<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let rate = config.sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let splits: Vec<Control<Hz>> = self
            .cells
            .splits
            .iter()
            .map(|cell| Control::declare(&mut ports, cell.clone(), OctaveLaw, cutoff_range(rate)))
            .collect();
        let bands = splits.len() + 1;
        for _ in 0..bands {
            ports.audio_output(self.map);
        }
        let width = self.map.channels();
        let aim = CrossoverAim { splits, rate };
        let values = aim.values();
        let initial = aim.design(values);
        let channels = ChannelCount::clamped(width.count() * bands);
        let crossover = Dsp::new(width, initial, Samples::new(GRID), Samples::new(GRID))
            .map_err(|error| PrepareError::Failed(Box::new(error)))?;
        let processor = CrossoverProcessor {
            designed: DesignedValues::new(values),
            scratch: PlanesBuf::zero(channels, Samples::new(config.max_block().get())),
            crossover,
            aim,
            idle: Idle::new(Latency::ZERO, Tail::Unknown),
            signal,
            width: width.count(),
        };
        Ok(ports.finish(processor))
    }
}

struct CrossoverAim {
    splits: Vec<Control<Hz>>,
    rate: SampleRate,
}

impl CrossoverAim {
    fn values(&self) -> [f64; MAX_SPLITS] {
        let mut values = [0.0; MAX_SPLITS];
        for (value, split) in values.iter_mut().zip(&self.splits) {
            *value = split.value();
        }
        values
    }

    /// The design of the splits `values`, each at least [`SPACING`] above the one before it and
    /// all below the top of the range, through the dsp's clamped design.
    fn design(&self, values: [f64; MAX_SPLITS]) -> CrossoverDesign {
        let count = self.splits.len();
        let top = *cutoff_range(self.rate).end();
        let mut splits = [Hz::new(0.0); MAX_SPLITS];
        let mut floor = 0.0;
        for (split, &value) in splits.iter_mut().zip(&values).take(count) {
            floor = f64::max(value, floor * SPACING);
            *split = Hz::new(floor);
        }
        // Splits that passed the top are read just under it, each under the next.
        let mut ceiling = top.get();
        for split in splits[..count].iter_mut().rev() {
            ceiling = f64::min(split.get(), ceiling);
            *split = Hz::new(ceiling);
            ceiling /= SPACING;
        }
        CrossoverDesign::clamped(splits[0], &splits[1..count], self.rate)
    }
}

struct CrossoverProcessor<F: Float> {
    crossover: Dsp<F>,
    aim: CrossoverAim,
    designed: DesignedValues<MAX_SPLITS>,
    scratch: PlanesBuf<F>,
    idle: Idle,
    signal: AudioInput,
    width: usize,
}

impl<F: Float> CrossoverProcessor<F> {
    fn retarget(&mut self, design: CrossoverDesign) {
        // The band count of every design is the one the crossover was built with.
        let _ = self.crossover.retarget(design);
    }
}

impl<F: Float> Processor<F> for CrossoverProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        let skipped = self.idle.start_block(first, frames);
        if adding {
            let cells = self.aim.values();
            self.retarget(self.aim.design(cells));
            self.crossover.jump_to_target();
            self.designed = DesignedValues::new(cells);
        }
        // The frames skipped move the crossover on, before a woken node reads a cell.
        self.crossover.advance(skipped);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.aim.splits.iter().all(|split| split.is_silent(&inputs));
            let input = inputs.get(self.signal);
            for cell in Grid::new(GRID).cells(first, frames) {
                if cell.on_grid {
                    let values = self.aim.values();
                    if self.designed.update(values) {
                        self.retarget(self.aim.design(values));
                    }
                }
                let range = cell.range;
                // A grid cell is at most `GRID` frames long. A split the crossover has not takes a
                // signal of zeros, which it does not read.
                let zeros = [F::ZERO; GRID];
                let mut splits = [Modulation {
                    law: Offset::Linear,
                    frames: &zeros[..],
                }; MAX_SPLITS];
                for (signal, split) in splits.iter_mut().zip(&self.aim.splits) {
                    *signal = split.modulation(&inputs, range.clone());
                }
                let signals = CrossoverSignals { splits };
                let mut scratch = self.scratch.as_planes_mut();
                let done = match Block::new(
                    input.slice(range.clone()),
                    scratch.slice_mut(range.clone()),
                ) {
                    Ok(mut block) => self.crossover.process(signals, &mut block).is_ok(),
                    Err(_) => false,
                };
                for (band, (_, mut planes)) in outputs.iter_mut().enumerate() {
                    if done {
                        for channel in 0..self.width {
                            planes.plane_mut(channel)[range.clone()].copy_from_slice(
                                &scratch.plane(band * self.width + channel)[range.clone()],
                            );
                        }
                    } else {
                        planes.slice_mut(range.clone()).silence();
                    }
                }
            }
        }
        if quiet {
            self.idle.set_tail(self.crossover.tail(Idle::FLOOR));
        }
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.crossover,
            Dsp::is_at_rest,
            // A reset would end a glide.
            |crossover| {
                if !crossover.is_ramping() {
                    crossover.reset();
                }
            },
        ) {
            io.report_idle();
        }
    }
}
