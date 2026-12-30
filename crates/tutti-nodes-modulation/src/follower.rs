//! The envelope follower node.

use crate::GRID;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::PeakDetector;
use tutti_dsp_interpolation::Offset;
use tutti_graph_controls::{Control, DesignedValues, Grid, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Ballistics, Latency, SampleRate, Seconds, Tail};

/// The knobs of an [`EnvelopeFollower`]: how fast it rises and falls.
///
/// Clones are the same knobs, so any thread can have one.
///
/// Each time is a *time constant*: how long the level takes to cover about 63 % of the way to a
/// steady input. A negative time reads as 0, which jumps to the input.
#[derive(Clone, Debug, Controls)]
pub struct EnvelopeFollowerControls {
    /// The time constant of a rise. A control input adds seconds to it.
    pub attack: Param<Seconds>,
    /// The time constant of a fall. A control input adds seconds to it.
    pub release: Param<Seconds>,
}

/// Follows how loud a signal is, as a control signal.
///
/// It takes the size of the loudest channel, sample by sample, and smooths it: fast or slowly on
/// the way up (*attack*), and on the way down (*release*). Use it to let one sound move a control
/// of another, for instance to duck music under a voice.
///
/// The output is mono and never below 0. A sample that is not finite counts as silence. The
/// smoothing is that of `tutti_dsp_dynamics::PeakDetector`.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the attack control input, mono: seconds to add |
/// | audio input 2 | the release control input, mono: seconds to add |
/// | audio output 0 | the level, mono |
///
/// # Latency, tail and idle
///
/// There is no latency. After the input goes silent the level takes a while to fall: the *tail* is
/// the time the release needs to fall 120 dB, and one frame more. The node then rests and puts out
/// zeros. It also rests as soon as a silent input has left the level at exactly 0.
///
/// A release so long that each step rounds to nothing keeps the level where it was. The node then
/// rests putting out that level, and writing a time wakes it.
///
/// # Changing the times
///
/// The times are read every [`GRID`] frames (16). The level carries on from where it
/// is.
///
/// # Examples
///
/// A steady input, with an attack of 1 ms (48 frames):
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_modulation::EnvelopeFollower;
/// use tutti_units::Seconds;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut follower, _controls) =
///     EnvelopeFollower::<f32>::new(ChannelMap::MONO, Seconds::new(0.001), Seconds::new(0.1));
///
/// let mut rig = NodeRig::prepare(&mut follower, RenderConfig::default())?;
/// let signal = rig.declaration().audio_inputs().iter().next().unwrap().0;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(-1.0); // the size is what counts
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(480), start)?;
///
/// let level = rig.audio_output(out);
/// assert!((level.plane(0)[47] - 0.632).abs() < 0.001); // one time constant: 1 - 1/e
/// assert!((level.plane(0)[479] - 1.0).abs() < 0.001);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct EnvelopeFollower<F> {
    map: ChannelMap,
    attack: Param<Seconds>,
    release: Param<Seconds>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> EnvelopeFollower<F> {
    /// Creates a follower of a signal with the channels of `map`, and the knobs of its two times.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_modulation::EnvelopeFollower;
    /// use tutti_units::Seconds;
    ///
    /// let (_node, controls) =
    ///     EnvelopeFollower::<f32>::new(ChannelMap::STEREO, Seconds::new(0.005), Seconds::new(0.2));
    /// controls.release.store(Seconds::new(0.5)); // let go more slowly
    /// assert_eq!(controls.attack.load(), Seconds::new(0.005));
    /// ```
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
        let detector = PeakDetector::<F>::new(times(designed), sample_rate);
        let processor = FollowerProcessor {
            tail: detector.tail(Idle::FLOOR),
            detector,
            sample_rate,
            designed: DesignedValues::new(designed),
            aimed: designed,
            resting: None,
            idle: Idle::new(Latency::ZERO, Tail::None),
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
            self.tail = self.detector.tail(Idle::FLOOR);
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
