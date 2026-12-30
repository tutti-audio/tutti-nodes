//! The slew node: a one-pole smoother with a time to rise and a time to fall.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::Follower;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_section::OnePoleState;
use tutti_graph_controls::{Control, DesignedValues, Grid, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Ballistics, Latency, SampleRate, Seconds, Tail};

use crate::design::GRID;

/// The knobs of a [`Slew`]: how fast it rises and falls.
///
/// Clones are the same knobs, so any thread can have one. A time below 0 is read as 0, which
/// follows the signal at once.
#[derive(Clone, Debug, Controls)]
pub struct SlewControls {
    /// The time constant while the signal is above the output. A control input moves it in octaves.
    pub rise: Param<Seconds>,
    /// The time constant while the signal is at or below the output. A control input moves it in
    /// octaves.
    pub fall: Param<Seconds>,
}

/// Smooths a signal, with one speed for going up and another for going down.
///
/// Use it to take the steps out of a control signal, or as a soft lag on audio. It follows the
/// signal itself, sign and all. To follow how *loud* a signal is, use the `EnvelopeFollower` of
/// `tutti-nodes-modulation`.
///
/// Each sample the output moves a fixed share of the way to the input. After one time constant it
/// has gone `1 - 1/e`, about 63 %, of the way to a steady input. It is not a limit on the speed:
/// a longer way is moved faster. It runs `tutti-dsp-dynamics`' `Follower`.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the rise control input, mono: octaves to add to the time |
/// | audio input 2 | the fall control input, mono: octaves to add to the time |
/// | audio output 0 | the smoothed signal, with the signal's channels |
///
/// # Latency, tail and idle
///
/// There is no latency. Every channel starts at 0. A sample that is not finite leaves the output
/// where it was. The node rests once its inputs are silent and the output no longer moves: at 0,
/// or, under a time so long that each step rounds to nothing, where the sound left it. Writing a
/// time wakes it.
///
/// # Changing the times
///
/// The times are read every [`GRID`] frames (16) and act at once. The output does not
/// jump, since only its speed changes.
///
/// # Examples
///
/// A step up, with a rise time of 1 ms (48 samples):
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_filter::Slew;
/// use tutti_units::Seconds;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut slew, _controls) =
///     Slew::<f32>::new(ChannelMap::MONO, Seconds::new(0.001), Seconds::new(0.05));
///
/// let mut rig = NodeRig::prepare(&mut slew, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<3>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
/// assert!((rig.audio_output(out).plane(0)[47] - 0.632).abs() < 1e-3);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Slew<F> {
    map: ChannelMap,
    rise: Param<Seconds>,
    fall: Param<Seconds>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Slew<F> {
    /// Creates a slew for the channels of `map`, and the knobs of its two times.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_filter::Slew;
    /// use tutti_units::Seconds;
    ///
    /// let (_node, controls) =
    ///     Slew::<f32>::new(ChannelMap::MONO, Seconds::new(0.001), Seconds::new(0.05));
    /// controls.fall.store(Seconds::new(0.2)); // let go more slowly
    /// ```
    #[must_use]
    pub fn new(map: ChannelMap, rise: Seconds, fall: Seconds) -> (Self, SlewControls) {
        let controls = SlewControls {
            rise: Param::new(rise),
            fall: Param::new(fall),
        };
        let node = Self {
            map,
            rise: controls.rise.clone(),
            fall: controls.fall.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

fn follower<F: Float>(values: [f64; 2], rate: SampleRate) -> Follower<F> {
    let [rise, fall] = values;
    Follower::new(
        Ballistics::clamped(Seconds::new(rise), Seconds::new(fall)),
        rate,
    )
}

impl<F: Float> Node<F> for Slew<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let times = Seconds::ZERO..=Seconds::new(f64::MAX);
        let rise = Control::declare(
            &mut ports,
            self.rise.clone(),
            Offset::Octaves,
            times.clone(),
        );
        let fall = Control::declare(&mut ports, self.fall.clone(), Offset::Octaves, times);
        let out = ports.audio_output(self.map);
        let designed = [rise.value(), fall.value()];
        let processor = SlewProcessor {
            follower: follower(designed, rate),
            states: vec![OnePoleState::ZERO; self.map.channels().count()],
            resting: None,
            designed: DesignedValues::new(designed),
            aimed: designed,
            idle: Idle::new(Latency::ZERO, Tail::Unknown),
            rate,
            signal,
            rise,
            fall,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct SlewProcessor<F: Float> {
    follower: Follower<F>,
    /// The output of each channel.
    states: Vec<OnePoleState<F>>,
    designed: DesignedValues<2>,
    /// The rise and fall the follower is designed for.
    aimed: [f64; 2],
    /// The rise and fall it was designed for when a value other than 0 was reported at rest; `None`
    /// where every channel rests at 0, which no time moves.
    resting: Option<[f64; 2]>,
    idle: Idle,
    rate: SampleRate,
    signal: AudioInput,
    rise: Control<Seconds>,
    fall: Control<Seconds>,
    out: AudioOutput,
}

impl<F: Float> SlewProcessor<F> {
    /// Whether a cell was written since a value other than 0 was reported at rest.
    fn written(&self) -> bool {
        self.resting.is_some_and(|cells| {
            cells.map(f64::to_bits) != [self.rise.value(), self.fall.value()].map(f64::to_bits)
        })
    }
}

impl<F: Float> Processor<F> for SlewProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        // A slew at rest has nothing to move over skipped frames.
        let _ = self.idle.start_block(first, frames);
        if adding {
            // The cells alone: a control input is read from the next point of the grid on.
            let cells = [self.rise.value(), self.fall.value()];
            self.follower = follower(cells, self.rate);
            self.designed = DesignedValues::new(cells);
            self.aimed = cells;
        }
        // A cell written under a resting value may move it again.
        if self.written() {
            self.idle.end_report();
        }
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.rise.is_silent(&inputs)
                && self.fall.is_silent(&inputs);
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                if cell.on_grid {
                    let start = cell.range.start;
                    let values = [
                        self.rise.value_at(&inputs, start),
                        self.fall.value_at(&inputs, start),
                    ];
                    if self.designed.update(values) {
                        self.aimed = values;
                        self.follower = follower(values, self.rate);
                    }
                }
                for (c, state) in self.states.iter_mut().enumerate() {
                    let range = cell.range.clone();
                    let x = &signal.plane(c)[range.clone()];
                    let y = &mut output.plane_mut(c)[range];
                    for (y, &x) in y.iter_mut().zip(x) {
                        *y = self.follower.step(state, x);
                    }
                }
            }
        }
        // A state one frame of silence leaves as it is rests there: at 0, or, under a fall so long
        // that its step is 0 in `F`, where the sound left it. A step that only rounds away moves the
        // state later, by what the state's compensation gathers.
        let follower = &self.follower;
        let at_rest = |states: &Vec<OnePoleState<F>>| {
            states.iter().all(|state| {
                let mut next = *state;
                let y = follower.step(&mut next, F::ZERO);
                state.get() == F::ZERO || (y == state.get() && next == *state)
            })
        };
        if self
            .idle
            .rest_runner(quiet, frames, &mut self.states, at_rest, |states| {
                states.fill(OnePoleState::ZERO);
            })
        {
            self.resting = None;
            for (c, state) in self.states.iter().enumerate() {
                if state.get() != F::ZERO {
                    io.rest_audio(self.out, c, state.get());
                    self.resting = Some(self.aimed);
                }
            }
            io.report_idle();
        }
    }
}
