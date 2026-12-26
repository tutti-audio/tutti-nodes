//! The Linkwitz-Riley crossover node: one signal in, one output for each band.

use crate::design::{GRID, cutoff_range};
use core::fmt;
use core::marker::PhantomData;
use tutti_buffers::{Block, ChannelCount, ChannelMap, Float, PlanesBuf};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_recursive_design::{Crossover as Dsp, CrossoverDesign, CrossoverSignals, MAX_SPLITS};
use tutti_graph_node::{
    AudioInput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Hz, SampleRate, Samples, Tail};

/// How much higher than the split before it a split reads at least: 1 percent.
const SPACING: f64 = 1.01;

/// The cells an app writes to move a [`Crossover`]; clones share the cells.
///
/// Each split is clamped to [`MIN_CUTOFF`](crate::MIN_CUTOFF) up to 0.499 of the sample rate where
/// the crossover reads its cell, and then to at least 1 percent above the split before it (a split
/// that would be lower or the same is read just above it, and splits that would pass the top are read
/// just below it); a cell keeps what was written. What a control input adds is kept by the dsp runner
/// in its own domain (`CrossoverDesign::clamped`, which keeps the splits at least 0.1 percent apart).
#[derive(Clone, Debug, Controls)]
pub struct CrossoverControls {
    /// The frequency of each split, lowest band's edge first. A control input moves it in octaves.
    pub splits: Box<[Param<Hz>]>,
}

/// What [`Crossover::new`] refuses: a count of splits that does not make two to six bands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SplitCountError {
    splits: usize,
}

impl SplitCountError {
    /// The count of splits that was refused.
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

/// A Linkwitz-Riley crossover over tutti-dsp-recursive-design: a band tree of two to six bands,
/// of a width and a band count chosen when it is built.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio inputs 1 up to the split count: the control input of each split, lowest first, mono,
///    an offset in octaves;
/// 3. audio outputs 0 up to the band count: the band of each output, lowest first, each of the
///    signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Response
///
/// Each split is a Linkwitz-Riley pair of order 4: a low-pass and a high-pass of two cascaded
/// second-order Butterworth sections, each 6.02 dB down (a gain of 0.5) at the split and in phase
/// there, so that the two sum to a flat magnitude. Every band carries the all-pass of the splits
/// above it, so the bands of the whole crossover sum to a flat magnitude at every frequency (an
/// all-pass, not a delayed copy). The lowest band has the gain 1 at DC and the others none.
///
/// # Controls
///
/// The cells are read at every frame that is a multiple of [`GRID`] (counted from frame 0 of the
/// graph's outputs) and on the first frame of a node added past frame 0, and the dsp moves its splits to a new design
/// in [`GRID`] frames; the design is made again only when a cell moved. The control inputs go to the
/// dsp runner (`CrossoverSignals`) and are never ramped: they are read at every 8th frame counted from
/// the frame the node was built at (frame 0 of the graph's outputs, for a node that was skipped or
/// added late), so an input acts from the next of those. A frame that is not finite moves nothing, and
/// the output does not depend on where the blocks were cut.
///
/// # Latency, tail and idle
///
/// The latency is none. With the signal and every control input silent for the longest tail of the
/// bands, to 120 dB down (`Crossover::tail`, read from the poles of each band's sections, and no
/// figure while a split moves or a control input moved one in the last call), the node reports idle
/// and clears the states in that call, and a skipped crossover is moved on by the frames skipped
/// (`Crossover::advance`). It reports too once the splits have arrived and every state is exactly
/// 0. A write to a cell wakes a skipped node (`Processor::wakes`), which moves
/// the crossover on before it reads the cell, so from that call on it plays as a node called all
/// along does. The bands are written through a scratch buffer of the largest block that
/// the node allocates when it is prepared.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_filter::Crossover;
/// use tutti_units::Hz;
///
/// // Three bands: below 300 Hz, from 300 Hz to 3 kHz and above.
/// let (mut crossover, controls) =
///     Crossover::<f32>::new(ChannelMap::STEREO, &[Hz::new(300.0), Hz::new(3_000.0)])?;
/// controls.splits[1].store(Hz::new(4_000.0));
/// let (declaration, _processor) = prepare_alone(&mut crossover, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// assert_eq!(declaration.audio_outputs().len(), 3);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Crossover<F> {
    map: ChannelMap,
    cells: CrossoverControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Crossover<F> {
    /// A crossover over `map` with a split at each of `frequencies` (one more band than splits), and
    /// the cells that move them.
    ///
    /// # Errors
    ///
    /// [`SplitCountError`] for no split or more than five.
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
            .map(|cell| {
                Control::declare(
                    &mut ports,
                    cell.clone(),
                    Offset::Octaves,
                    cutoff_range(rate),
                )
            })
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
            idle: Idle::new(Tail::Unknown),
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
            Dsp::reset,
        ) {
            io.report_idle();
        }
    }
}
