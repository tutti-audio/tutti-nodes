//! The Linkwitz-Riley crossover node: one signal in, one output for each band.

use crate::design::{GRID, MIN_CUTOFF, cutoff_range};
use core::fmt;
use core::marker::PhantomData;
use tutti_buffers::{Block, ChannelCount, ChannelMap, Float, PlanesBuf};
use tutti_dsp_recursive_design::{Crossover as Dsp, CrossoverDesign, CrossoverError, MAX_SPLITS};
use tutti_dsp_section::Section;
use tutti_graph_node::{AudioInput, Declaration, Io, Node, PrepareError, Processor, RenderConfig};
use tutti_nodes_control::{Aimed, Control, Grid, Offset};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Hz, SampleRate, Samples, Tail};

/// The most sections of one band: a band of five splits has two high-pass sections for each
/// earlier split, two low-pass sections of its own and an all-pass section for each later one,
/// and the dsp holds at most this many sections of any cascade.
const SECTIONS: usize = 32;

/// How much higher than the split before it a split reads at least: 1 percent.
const SPACING: f64 = 1.01;

/// The cells an app writes to move a [`Crossover`]; clones share the cells.
///
/// Each split is clamped to [`MIN_CUTOFF`](crate::MIN_CUTOFF) up to 0.499 of the sample rate where
/// the crossover reads it, after the control input has moved it, and then to at least 1 percent
/// above the split before it (a split that would be lower or the same is read just above it, and
/// a run of splits that would pass the top is read just below it); a cell keeps what was written.
#[derive(Clone, Debug)]
pub struct CrossoverControls {
    /// The frequency of each split, lowest band's edge first. A control input moves it in octaves.
    pub splits: Box<[Param<Hz>]>,
}

/// What [`Crossover::new`] refuses: a count of splits that does not make two to six bands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
/// The crossover is aimed at every frame that is a multiple of [`GRID`] (counted from frame 0 of
/// the graph's outputs, so the output does not depend on where the blocks were cut), at the value
/// each split has at that frame, and the dsp moves its splits to them in [`GRID`] frames. A
/// control input that is NaN or infinite at that frame moves nothing. The design is made again
/// only when a value moved.
///
/// # Latency, tail and idle
///
/// The latency is none. With the signal and every control input silent for the longest tail of the
/// bands, to 120 dB down (the tail of each band's sections), the node reports idle and clears the
/// states in that call. The bands are written through a scratch buffer of the largest block that
/// the node allocates when it is prepared.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_filter::Crossover;
/// use tutti_units::Hz;
///
/// // Three bands: below 300 Hz, from 300 Hz to 3 kHz and above.
/// let (mut crossover, controls) =
///     Crossover::<f32>::new(ChannelMap::STEREO, &[Hz::new(300.0), Hz::new(3_000.0)])?;
/// controls.splits[1].store(Hz::new(4_000.0));
/// let (declaration, _processor) = crossover.prepare(&RenderConfig::default())?;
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
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = config.sample_rate();
        let mut ports = Declaration::new();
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
        let initial = aim
            .design(values)
            .map_or_else(|| aim.fallback(), Ok)
            .map_err(|error| PrepareError::Failed(Box::new(error)))?;
        let channels = ChannelCount::clamped(width.count() * bands);
        let crossover = Dsp::new(width, initial, Samples::new(GRID), Samples::new(GRID))
            .map_err(|error| PrepareError::Failed(Box::new(error)))?;
        let processor = CrossoverProcessor {
            aimed: Aimed::new(values),
            tail: None,
            target: initial,
            scratch: PlanesBuf::zero(channels, Samples::new(config.max_block().get())),
            crossover,
            aim,
            idle: Idle::new(Tail::Unknown),
            signal,
            width: width.count(),
        };
        Ok((ports, Box::new(processor)))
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

    fn at<F: Float>(
        &self,
        inputs: &tutti_graph_node::AudioInputs<'_, '_, F>,
        frame: usize,
    ) -> [f64; MAX_SPLITS] {
        let mut values = [0.0; MAX_SPLITS];
        for (value, split) in values.iter_mut().zip(&self.splits) {
            *value = split.at(inputs, frame);
        }
        values
    }

    /// The design of the splits `values`, each at least [`SPACING`] above the one before it and
    /// all below the top of the range, or `None` when the dsp refuses it.
    fn design(&self, values: [f64; MAX_SPLITS]) -> Option<CrossoverDesign> {
        let count = self.splits.len();
        let top = *cutoff_range(self.rate).end();
        let mut splits = [Hz::new(0.0); MAX_SPLITS];
        let mut floor = 0.0;
        for (split, &value) in splits.iter_mut().zip(&values).take(count) {
            floor = f64::max(value, floor * SPACING);
            *split = Hz::new(floor);
        }
        // A run that passed the top is read just under it, each split under the next.
        let mut ceiling = top.get();
        for split in splits[..count].iter_mut().rev() {
            ceiling = f64::min(split.get(), ceiling);
            *split = Hz::new(ceiling);
            ceiling /= SPACING;
        }
        CrossoverDesign::new(&splits[..count], self.rate).ok()
    }

    /// The design of splits each [`SPACING`] above the one before it from the lowest cutoff, for a
    /// crossover whose controls the dsp refused at the start.
    fn fallback(&self) -> Result<CrossoverDesign, CrossoverError> {
        let mut splits = [Hz::new(0.0); MAX_SPLITS];
        let mut at = MIN_CUTOFF.get();
        for split in &mut splits[..self.splits.len()] {
            at *= SPACING;
            *split = Hz::new(at);
        }
        CrossoverDesign::new(&splits[..self.splits.len()], self.rate)
    }

    /// The longest tail of the bands of `design`, to [`Idle::FLOOR`].
    fn tail<F: Float>(design: &CrossoverDesign) -> Tail {
        (0..design.bands()).fold(Tail::None, |tail, band| {
            let sections = design
                .band(band)
                .and_then(|sos| sos.svf::<F, SECTIONS>().ok());
            tail.max(sections.map_or(Tail::Unknown, |series| series.tail(Idle::FLOOR)))
        })
    }
}

struct CrossoverProcessor<F: Float> {
    crossover: Dsp<F>,
    aim: CrossoverAim,
    aimed: Aimed<MAX_SPLITS>,
    /// The design the crossover is moving to, and its tail once asked for.
    target: CrossoverDesign,
    tail: Option<Tail>,
    scratch: PlanesBuf<F>,
    idle: Idle,
    signal: AudioInput,
    width: usize,
}

impl<F: Float> CrossoverProcessor<F> {
    fn retarget(&mut self, design: CrossoverDesign) {
        if self.crossover.retarget(design).is_ok() {
            self.target = design;
            self.tail = None;
        }
    }
}

impl<F: Float> Processor<F> for CrossoverProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let resumed = self.idle.resumed();
        let (first, frames) = (io.output_frame(), io.block_frames());
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.aim.splits.iter().all(|split| split.is_silent(&inputs));
            let input = inputs.get(self.signal);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                if resumed && start == 0 {
                    // The calls that were skipped would have run on silent control inputs: the
                    // crossover is at the design of the cells' values, and what the controls read
                    // at this frame moves it from there.
                    let rest = self.aim.values();
                    if let Some(design) = self.aim.design(rest) {
                        self.retarget(design);
                        self.crossover.jump_to_target();
                    }
                    self.aimed = Aimed::new(rest);
                }
                if cell.on_grid {
                    let values = self.aim.at(&inputs, start);
                    if self.aimed.moved(values)
                        && let Some(design) = self.aim.design(values)
                    {
                        self.retarget(design);
                    }
                }
                let range = cell.range;
                let mut scratch = self.scratch.as_planes_mut();
                let done = match Block::new(
                    input.slice(range.clone()),
                    scratch.slice_mut(range.clone()),
                ) {
                    Ok(mut block) => self.crossover.process(&mut block).is_ok(),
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
        // The tail follows the design while the node is still ringing; once it has reported idle
        // it stays idle through the silent calls that follow, whatever the cells do meanwhile, as
        // the skipped calls would.
        if quiet && !resumed {
            let tail = *self
                .tail
                .get_or_insert_with(|| CrossoverAim::tail::<F>(&self.target));
            self.idle.set_tail(tail);
        }
        if self.idle.rest(quiet, frames, || self.crossover.reset()) {
            io.report_idle();
        }
    }
}
