//! The envelope follower node.

use crate::GRID;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::PeakDetector;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_section::{OnePole, ring};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Ballistics, SampleRate, SampleSpan, Samples, Seconds, Tail};

/// The cells an app writes to move an [`EnvelopeFollower`]; clones share the cells.
///
/// A time is a time constant: the frames in which the level covers `1 - 1/e` of the way to a
/// constant input. A negative time reads as 0, which jumps to the input.
#[derive(Clone, Debug)]
pub struct EnvelopeFollowerControls {
    /// The time constant of a rise. A control input adds to it, in seconds.
    pub attack: Param<Seconds>,
    /// The time constant of a fall. A control input adds to it, in seconds.
    pub release: Param<Seconds>,
}

/// A peak envelope follower over `tutti_dsp_dynamics::PeakDetector`: the magnitude of the loudest
/// channel of the input, smoothed with an attack time when it rises and a release time when it
/// falls, as a mono control signal that is 0 or more.
///
/// A sample that is not finite reads as quiet.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the attack control input, mono, an offset in seconds;
/// 3. audio input 2: the release control input, mono, an offset in seconds;
/// 4. audio output 0: the envelope, mono.
///
/// # Controls
///
/// The times are taken at every frame that is a multiple of [`GRID`], counted from frame 0 of the
/// graph's outputs, at the value each control has at that frame; the level is kept when a time
/// moves.
///
/// # Latency, tail and idle
///
/// The latency is none. The tail is the frames the release takes to bring the level down to
/// -120 dB of where it was, and one more; the node reports idle once its inputs have been silent for
/// that long, or once the level is exactly 0, and then writes zeros. A release so long that its step
/// is 0 leaves the level where the sound left it: the node reports idle with that value named
/// ([`Io::rest_audio`](tutti_graph_node::Io::rest_audio)), and a write of a time wakes it.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_modulation::EnvelopeFollower;
/// use tutti_units::Seconds;
///
/// let (mut follower, controls) =
///     EnvelopeFollower::<f32>::new(ChannelMap::MONO, Seconds::new(0.01), Seconds::new(0.1));
/// controls.release.store(Seconds::new(0.5));
/// let (declaration, _processor) = prepare_alone(&mut follower, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct EnvelopeFollower<F> {
    map: ChannelMap,
    attack: Param<Seconds>,
    release: Param<Seconds>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> EnvelopeFollower<F> {
    /// A follower of a signal of `map` with the time constants `attack` and `release`, and the
    /// cells that move them.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        attack: Seconds,
        release: Seconds,
    ) -> (Self, EnvelopeFollowerControls) {
        let controls = EnvelopeFollowerControls {
            attack: Param::new(attack),
            release: Param::new(release),
        };
        let node = Self {
            map,
            attack: controls.attack.clone(),
            release: controls.release.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The ballistics of the attack and release times, in that order.
fn times(values: [f64; 2]) -> Ballistics {
    Ballistics::clamped(Seconds::new(values[0]), Seconds::new(values[1]))
}

/// The frames the release pole of `times` takes to reach the idle floor, in the float the detector
/// runs in.
fn release_tail<F: Float>(times: Ballistics, rate: SampleRate) -> Tail {
    let pole = OnePole::<F>::from_time_constant(Some(times.release()), rate);
    let span = ring(pole.decay().into(), Idle::FLOOR);
    if span == SampleSpan::MAX {
        return Tail::Unbounded;
    }
    match span.to_samples_ceil().get() {
        0 => Tail::None,
        frames => Tail::Finite(Samples::new(frames.saturating_add(1))),
    }
}

impl<F: Float> Node<F> for EnvelopeFollower<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let sample_rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let longest = Seconds::ZERO..=Seconds::new(f64::MAX);
        let attack = Control::declare(
            &mut ports,
            self.attack.clone(),
            Offset::Linear,
            longest.clone(),
        );
        let release = Control::declare(&mut ports, self.release.clone(), Offset::Linear, longest);
        let out = ports.audio_output(ChannelMap::MONO);
        let designed = [attack.value(), release.value()];
        let processor = FollowerProcessor {
            detector: PeakDetector::<F>::new(times(designed), sample_rate),
            sample_rate,
            designed: DesignedValues::new(designed),
            aimed: designed,
            resting: None,
            tail: release_tail::<F>(times(designed), sample_rate),
            idle: Idle::new(Tail::None),
            signal,
            attack,
            release,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct FollowerProcessor<F: Float> {
    detector: PeakDetector<F>,
    sample_rate: SampleRate,
    designed: DesignedValues<2>,
    /// The attack and release the detector is designed for.
    aimed: [f64; 2],
    /// The attack and release it was designed for when a level other than 0 was reported at rest;
    /// `None` where it rests at 0, which no time moves.
    resting: Option<[f64; 2]>,
    /// The tail of the release in force.
    tail: Tail,
    idle: Idle,
    signal: AudioInput,
    attack: Control<Seconds>,
    release: Control<Seconds>,
    out: AudioOutput,
}

impl<F: Float> FollowerProcessor<F> {
    /// Whether a cell was written since a level other than 0 was reported at rest.
    fn written(&self) -> bool {
        self.resting.is_some_and(|times| {
            times.map(f64::to_bits) != [self.attack.value(), self.release.value()].map(f64::to_bits)
        })
    }

    fn aim(&mut self, values: [f64; 2]) {
        if self.designed.update(values) {
            self.aimed = values;
            let times = times(values);
            self.detector.retarget(times, self.sample_rate);
            self.tail = release_tail::<F>(times, self.sample_rate);
        }
    }
}

impl<F: Float> Processor<F> for FollowerProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once; after a skip it takes them at
        // the points of its grid, as one called all along does.
        let adding = self.idle.is_first_call() && first.get() > 0;
        if adding {
            self.aim([self.attack.value(), self.release.value()]);
        }
        // A cell written under a resting level may move it again.
        if self.written() {
            self.idle.end_report();
        }
        self.idle.start_block(first, frames);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.attack.is_silent(&inputs)
                && self.release.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                if cell.on_grid {
                    let values = [
                        self.attack.value_at(&inputs, cell.range.start),
                        self.release.value_at(&inputs, cell.range.start),
                    ];
                    self.aim(values);
                }
                let range = cell.range;
                self.detector
                    .follow_key(&input, range.clone(), &mut output.plane_mut(0)[range]);
            }
        }
        self.idle.set_tail(self.tail);
        // A detector one frame of silence leaves as it is rests there: at 0, or, under a release so
        // long that its step is 0 in `F`, where the sound left it.
        let at_rest = |detector: &PeakDetector<F>| {
            let mut next = *detector;
            next.step(F::ZERO);
            detector.level() == F::ZERO || next == *detector
        };
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.detector,
            at_rest,
            PeakDetector::reset,
        ) {
            let level = self.detector.level();
            self.resting = None;
            if level != F::ZERO {
                io.rest_audio(self.out, 0, level);
                self.resting = Some(self.aimed);
            }
            io.report_idle();
        }
    }
}
