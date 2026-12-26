//! The limiter node.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::{
    Limiter as Runner, LimiterControls as RunnerControls, LimiterSignals, Lookahead,
};
use tutti_dsp_interpolation::Offset;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Db, Seconds, Tail};

/// The frames between two reads of the cells, at every frame that is a multiple of it.
const GRID: usize = 16;

/// The widest level, in dB either way, the dsp limiter takes a driven threshold or ceiling to.
const LEVEL: Db = Db::new(300.0);

/// What a [`Limiter`] measures to find the peak it limits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Detection {
    /// The largest sample of any channel at each frame: no output sample is over the ceiling.
    #[default]
    SamplePeak,
    /// The largest point of the signal reconstructed between the samples, found on a copy of the
    /// signal oversampled four times: no point between two output samples is over the ceiling by
    /// more than the dsp's `Limiter::TRUE_PEAK_MARGIN` (2 dB), a figure measured on noise, tones
    /// and spikes that the constant's docs qualify. The latency is the lookahead and the
    /// oversampler's delay.
    TruePeak,
}

/// The cells an app writes to move a [`Limiter`]; clones share the cells.
///
/// Each cell is kept inside its range: the threshold and the ceiling within 300 dB either way, the
/// release from the dsp limiter's `MIN_RELEASE` (1 ms) up.
/// What a control input adds at a frame is bounded by the dsp's domain and not by the cell's range.
#[derive(Clone, Debug, Controls)]
pub struct LimiterControls {
    /// The level above which the gain falls, in dB; a signal under it is moved by the drive,
    /// `ceiling - threshold`. A control input adds dB.
    pub threshold: Param<Db>,
    /// The level a peak is limited to, in dB: the output never exceeds it. A control input adds
    /// dB.
    pub ceiling: Param<Db>,
    /// The time constant of the gain recovering after a peak. A control input moves it in octaves.
    pub release: Param<Seconds>,
}

/// A lookahead limiter over tutti-dsp-dynamics, of a width, a lookahead and a detection chosen when
/// it is built: one gain from the loudest channel, applied to every channel after the signal has
/// been delayed by the lookahead.
///
/// The gain starts to fall the lookahead before a peak plays, by the same step each frame, so it is
/// down to the gain that takes the peak to the ceiling when the peak plays and never clicks on the
/// way, and it recovers with the release, smoothed over the same frames. A signal under the threshold is moved by the drive,
/// `ceiling - threshold`: a boost where the ceiling is over the threshold.
///
/// With [`Detection::TruePeak`] a sample louder than `2^100` (600 dB over full scale) is read as
/// `2^100`, on the audio path as in the detector, so the ceiling keeps at any input.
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
/// The three controls take their control inputs at every frame (`LimiterSignals`), so an input at
/// audio rate acts per frame, on the frame that enters the detector, the latency before it plays.
/// The cells are read at every frame that is a multiple of 16 counted from frame 0 of the graph's
/// outputs, and on the first frame of a node added past frame 0, so the output does not depend on
/// where the blocks were cut. A control input is never ramped: it is added to the control at every
/// frame by the dsp runner, which keeps the sum in its own domain, not in the range of the cell. A
/// frame that is not finite moves nothing.
///
/// # Latency, tail and idle
///
/// The latency is the dsp limiter's, `Limiter::latency`: the lookahead in whole frames for a sample
/// peak, and for a true peak the lookahead and the oversampler's delay. The node declares it. With
/// the signal and every control input silent for the dsp limiter's tail to 120 dB down
/// (`Limiter::tail`: the latency and one frame, then the release) the node reports idle and clears
/// the limiter's state in that call, which leaves the gain at the drive, where the silence takes it.
/// A write to a cell wakes a skipped node (`Processor::wakes`) and, in silence, starts the count
/// again, since the gain may now rest elsewhere and takes the release to reach it.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_dynamics::{Detection, Limiter, Lookahead};
/// use tutti_units::Db;
///
/// let (mut limiter, cells) =
///     Limiter::<f32>::new(ChannelMap::STEREO, Lookahead::DEFAULT, Detection::SamplePeak);
/// cells.ceiling.store(Db::new(-1.0));
/// let (declaration, _processor) = prepare_alone(&mut limiter, &RenderConfig::default())?;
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
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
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
        let designed = [threshold.value(), ceiling.value(), release.value()];
        let mut limiter = match self.detection {
            Detection::SamplePeak => Runner::new(self.map.channels(), rate, self.lookahead),
            Detection::TruePeak => Runner::true_peak(self.map.channels(), rate, self.lookahead)
                .map_err(PrepareError::failed)?,
        };
        limiter.retarget_clamped(&aim(designed));
        ports.set_latency(limiter.latency());
        let processor = LimiterProcessor {
            limiter,
            designed: DesignedValues::new(designed),
            idle: Idle::new(Tail::Unknown),
            signal,
            threshold,
            ceiling,
            release,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct LimiterProcessor<F: Float> {
    limiter: Runner<F>,
    designed: DesignedValues<3>,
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
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        let _ = self.idle.start_block(first, frames);
        let quiet;
        let mut written = false;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.threshold.is_silent(&inputs)
                && self.ceiling.is_silent(&inputs)
                && self.release.is_silent(&inputs);
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                if cell.on_grid || (adding && start == 0) {
                    let values = [
                        self.threshold.value(),
                        self.ceiling.value(),
                        self.release.value(),
                    ];
                    if self.designed.update(values) {
                        written = true;
                        self.limiter.retarget_clamped(&aim(values));
                    }
                }
                let range = cell.range;
                let signals = LimiterSignals {
                    threshold: self.threshold.modulation(&inputs, range.clone()),
                    ceiling: self.ceiling.modulation(&inputs, range.clone()),
                    release: self.release.modulation(&inputs, range.clone()),
                };
                run_range(&signal, &mut output, range, |block| {
                    self.limiter.process(signals, block)
                });
            }
        }
        if quiet {
            // A written cell may move where the gain rests, which it then takes the release to
            // reach: the report ends and the silence is counted anew.
            if written {
                self.idle.end_report();
                self.idle.set_tail(Tail::Unknown);
            }
            self.idle.set_tail(self.limiter.tail(Idle::FLOOR));
        }
        if self.idle.rest(quiet, frames, || self.limiter.reset()) {
            io.report_idle();
        }
    }
}
