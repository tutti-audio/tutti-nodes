//! The limiter node.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::{
    Limiter as Runner, LimiterControls as RunnerControls, LimiterSignals, Lookahead,
};
use tutti_dsp_interpolation::Offset;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Aimed, Control, Grid, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Db, Seconds, Tail};

/// The frames between two reads of the release: it is aimed at every frame that is a multiple of
/// it.
const GRID: usize = 16;

/// The widest level, in dB either way, the dsp limiter takes a driven threshold or ceiling to.
const LEVEL: Db = Db::new(300.0);

/// What a [`Limiter`] measures to find the peak it limits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Detection {
    /// The largest sample of any channel at each frame: no output sample is over the ceiling.
    #[default]
    SamplePeak,
    /// The largest point of the signal reconstructed between the samples, found on a copy of the
    /// signal oversampled four times: no point between two output samples is over the ceiling by
    /// more than the dsp's `Limiter::TRUE_PEAK_MARGIN` (1 dB). The latency is the lookahead or the
    /// oversampler's delay, whichever is longer.
    TruePeak,
}

/// The cells an app writes to move a [`Limiter`]; clones share the cells.
///
/// Each control is read where the node's control input has moved it, and kept inside its range:
/// the threshold and the ceiling within 300 dB either way, the release from the dsp limiter's
/// `MIN_RELEASE` (1 ms) up.
#[derive(Clone, Debug)]
pub struct LimiterControls {
    /// The level above which the gain falls, in dB; a signal under it is moved by the drive,
    /// `ceiling - threshold`. A control input adds dB, at every frame.
    pub threshold: Param<Db>,
    /// The level a peak is limited to, in dB: the output never exceeds it. A control input adds
    /// dB, at every frame.
    pub ceiling: Param<Db>,
    /// The time constant of the gain recovering after a peak. A control input moves it in octaves.
    pub release: Param<Seconds>,
}

/// A lookahead limiter over tutti-dsp-dynamics, of a width, a lookahead and a detection chosen when
/// it is built: one gain from the loudest channel, applied to every channel after the signal has
/// been delayed by the lookahead.
///
/// The gain falls to the gain that takes a peak to the ceiling as soon as the peak is seen, which
/// is the lookahead before it plays, so the fall is a ramp over the lookahead and never a click,
/// and recovers with the release. A signal under the threshold is moved by the drive,
/// `ceiling - threshold`: a boost where the ceiling is over the threshold.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. a control input each, mono, for the threshold, the ceiling and the release, in that order,
///    each an offset in the unit [`LimiterControls`] names;
/// 3. audio output 0: the limited signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing. There is no side chain: the
/// limiter measures its own signal.
///
/// # Controls
///
/// The threshold and the ceiling are read at every frame (`LimiterSignals`), so a control input at
/// audio rate moves them per frame and a write to a cell is heard from the next block's first
/// frame. The release is aimed at every frame that is a multiple of 16 counted from frame 0 of the
/// graph's outputs, so the output does not depend on where the blocks were cut.
///
/// # Latency, tail and idle
///
/// The latency is the dsp limiter's, `Limiter::latency`: the lookahead in whole frames for a sample
/// peak, and for a true peak the lookahead or the oversampler's delay, whichever is longer. The
/// node declares it. With the signal and every control input silent for the dsp limiter's tail to
/// 120 dB down (`Limiter::tail`: the lookahead and one frame, then the release) the node reports
/// idle and clears the limiter's state in that call. A silent signal rests the gain at the drive,
/// which the cleared limiter takes at its first peak.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_dynamics::{Detection, Limiter, Lookahead};
/// use tutti_units::Db;
///
/// let (mut limiter, cells) =
///     Limiter::<f32>::new(ChannelMap::STEREO, Lookahead::DEFAULT, Detection::SamplePeak);
/// cells.ceiling.store(Db::new(-1.0));
/// let (declaration, _processor) = limiter.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.latency().get().get(), 240); // 5 ms at 48 kHz
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Limiter<F> {
    map: ChannelMap,
    lookahead: Lookahead,
    detection: Detection,
    threshold: Param<Db>,
    ceiling: Param<Db>,
    release: Param<Seconds>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Limiter<F> {
    /// A limiter over `map` that looks `lookahead` ahead (rounded up to whole frames) and measures
    /// `detection`, at a threshold of -6 dB, a ceiling of -0.3 dB and a release of 100 ms, and the
    /// cells that move them.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        lookahead: Lookahead,
        detection: Detection,
    ) -> (Self, LimiterControls) {
        let defaults = RunnerControls::DEFAULT;
        let cells = LimiterControls {
            threshold: Param::new(defaults.threshold),
            ceiling: Param::new(defaults.ceiling),
            release: Param::new(defaults.release),
        };
        let node = Self {
            map,
            lookahead,
            detection,
            threshold: cells.threshold.clone(),
            ceiling: cells.ceiling.clone(),
            release: cells.release.clone(),
            float: PhantomData,
        };
        (node, cells)
    }
}

/// The dsp controls for the threshold, ceiling and release, in that order.
fn aim(values: [f64; 3]) -> RunnerControls {
    let [threshold, ceiling, release] = values;
    RunnerControls {
        threshold: Db::new(threshold),
        ceiling: Db::new(ceiling),
        release: Seconds::new(release),
    }
}

impl<F: Float> Node<F> for Limiter<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = config.sample_rate();
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let threshold = Control::declare(
            &mut ports,
            self.threshold.clone(),
            Offset::Linear,
            -LEVEL..=LEVEL,
        );
        let ceiling = Control::declare(
            &mut ports,
            self.ceiling.clone(),
            Offset::Linear,
            -LEVEL..=LEVEL,
        );
        let release = Control::declare(
            &mut ports,
            self.release.clone(),
            Offset::Octaves,
            RunnerControls::MIN_RELEASE..=Seconds::new(f64::MAX),
        );
        let out = ports.audio_output(self.map);
        let aimed = [threshold.value(), ceiling.value(), release.value()];
        let mut limiter = match self.detection {
            Detection::SamplePeak => Runner::new(self.map.channels(), rate, self.lookahead),
            Detection::TruePeak => Runner::true_peak(self.map.channels(), rate, self.lookahead)
                .map_err(PrepareError::failed)?,
        };
        limiter.retarget_clamped(&aim(aimed));
        ports.set_latency(limiter.latency());
        let frames = config.max_block().get();
        let processor = LimiterProcessor {
            limiter,
            thresholds: vec![F::ZERO; frames],
            ceilings: vec![F::ZERO; frames],
            aimed: Aimed::new(aimed),
            idle: Idle::new(Tail::Unknown),
            signal,
            threshold,
            ceiling,
            release,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct LimiterProcessor<F: Float> {
    limiter: Runner<F>,
    /// The threshold at each frame of the block, in dB.
    thresholds: Vec<F>,
    /// The ceiling at each frame of the block, in dB.
    ceilings: Vec<F>,
    aimed: Aimed<3>,
    idle: Idle,
    signal: AudioInput,
    threshold: Control<Db>,
    ceiling: Control<Db>,
    release: Control<Seconds>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for LimiterProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.threshold.is_silent(&inputs)
                && self.ceiling.is_silent(&inputs)
                && self.release.is_silent(&inputs);
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            let driven = self.thresholds[..frames.get()]
                .iter_mut()
                .zip(&mut self.ceilings[..frames.get()]);
            for (frame, (threshold, ceiling)) in driven.enumerate() {
                *threshold = F::from_design(self.threshold.at(&inputs, frame));
                *ceiling = F::from_design(self.ceiling.at(&inputs, frame));
            }
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                if cell.on_grid {
                    let values = [
                        self.threshold.at(&inputs, start),
                        self.ceiling.at(&inputs, start),
                        self.release.at(&inputs, start),
                    ];
                    if self.aimed.moved(values) {
                        self.limiter.retarget_clamped(&aim(values));
                    }
                }
                let range = cell.range;
                let signals = LimiterSignals {
                    threshold: Some(&self.thresholds[range.clone()]),
                    ceiling: Some(&self.ceilings[range.clone()]),
                };
                run_range(&signal, &mut output, range, |block| {
                    self.limiter.process(signals, block)
                });
            }
        }
        if quiet {
            self.idle.set_tail(self.limiter.tail(Idle::FLOOR));
        }
        if self.idle.rest(quiet, frames, || self.limiter.reset()) {
            io.report_idle();
        }
    }
}
