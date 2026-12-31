//! The limiter node.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_dynamics::{
    Limiter as Runner, LimiterControls as RunnerControls, LimiterSignals, Lookahead,
};
use tutti_graph_controls::{Control, DesignedValues, Grid, LinearLaw, OctaveLaw, Ports, run_range};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Db, Seconds, Tail};

/// The frames between two reads of the cells, at every frame that is a multiple of it.
const GRID: usize = 16;

/// The widest level, in dB either way, the dsp limiter takes a driven threshold or ceiling to.
const LEVEL: Db = Db::new(300.0);

/// How a [`Limiter`] finds the peaks of a signal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Detection {
    /// The largest sample of any channel. No output sample is over the ceiling.
    #[default]
    SamplePeak,
    /// The peaks of the smooth wave between the samples, which a sound card can play.
    ///
    /// They are found on a copy of the signal at four times the sample rate. No point between two
    /// output samples is over the ceiling by more than `Limiter::TRUE_PEAK_MARGIN` (2 dB). That
    /// figure was measured on noise, tones and spikes; see the constant in `tutti-dsp-dynamics` for
    /// its limits.
    ///
    /// It adds some latency to the lookahead.
    TruePeak,
}

/// The knobs of a [`Limiter`].
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct LimiterControls {
    /// The level above which the volume is turned down, in dB. A control input adds dB.
    ///
    /// A quieter signal is moved by `ceiling - threshold` dB, so make the two equal to leave it
    /// alone. It is kept within 300 dB either way.
    pub threshold: Param<Db>,
    /// The loudest level that comes out, in dB. A control input adds dB.
    ///
    /// It is kept within 300 dB either way.
    pub ceiling: Param<Db>,
    /// How fast the volume comes back after a peak, as a time constant.
    ///
    /// At least 1 ms. A control input moves it in octaves.
    pub release: Param<Seconds>,
}

/// A limiter: keeps a signal under a ceiling by turning it down in time.
///
/// It delays the signal a little, the *lookahead*, so it can start to turn down before a peak
/// plays. The gain falls in even steps and is down when the peak arrives, so there is no click. One
/// gain, from the loudest channel, applies to every channel.
/// The volume comes back with the release, smoothed over the lookahead.
///
/// It starts at a threshold of -6 dB, a ceiling of -0.3 dB and a release of 100 ms. A signal under
/// the threshold is therefore made 5.7 dB louder.
///
/// # Examples
///
/// A constant signal at full scale comes out at the ceiling, after the lookahead of 5 ms (240
/// samples at 48 kHz):
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_dynamics::{Detection, Limiter, Lookahead};
/// use tutti_units::Db;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut limiter, knobs) =
///     Limiter::<f32>::new(ChannelMap::MONO, Lookahead::DEFAULT, Detection::SamplePeak);
/// knobs.threshold.store(Db::new(-6.0));
/// knobs.ceiling.store(Db::new(-6.0));
///
/// let mut rig = NodeRig::prepare(&mut limiter, RenderConfig::default())?;
/// assert_eq!(rig.declaration().latency().get(), Samples::new(240));
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<4>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
///
/// let played = rig.audio_output(out).plane(0);
/// assert!(played.iter().all(|&x| x <= 0.502)); // -6 dB, never passed
/// assert!((played[511] - 0.501).abs() < 0.001);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | then | a mono control input each: threshold, ceiling, release |
/// | audio output 0 | the result, with the signal's channels |
///
/// There is no side-chain: a limiter listens to its own signal.
///
/// # Changing settings while it plays
///
/// A control input acts at every sample, on the sample that is coming in, which plays one latency
/// later. So a falling ceiling is reached by the time its sample plays. The knobs do not glide.
///
/// # Latency, tail and idle
///
/// The latency is the lookahead in whole samples; [`Detection::TruePeak`] adds the delay of its
/// measurement. The node reports it to the graph. It rests after silence, once the delayed signal
/// has played out and the release is over.
///
/// # Extreme input
///
/// With [`Detection::TruePeak`], a sample louder than `2^100` (600 dB over full scale) is read as
/// `2^100`, so the ceiling is kept at any input.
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
    /// Creates a limiter for a signal with the channels of `map`, and the knobs that move it.
    ///
    /// `lookahead` is rounded up to whole samples. See [`Limiter`] for an example.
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
            LinearLaw,
            -LEVEL..=LEVEL,
        );
        let ceiling = Control::declare(&mut ports, self.ceiling.clone(), LinearLaw, -LEVEL..=LEVEL);
        let release = Control::declare(
            &mut ports,
            self.release.clone(),
            OctaveLaw,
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
        let latency = limiter.latency();
        ports.set_latency(latency);
        let processor = LimiterProcessor {
            limiter,
            designed: DesignedValues::new(designed),
            idle: Idle::new(latency, Tail::Unknown),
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
        if self.idle.rest(quiet, frames, || {
            // A reset would end a glide.
            if !StatefulProcessor::is_ramping(&self.limiter) {
                self.limiter.reset();
            }
        }) {
            io.report_idle();
        }
    }
}
