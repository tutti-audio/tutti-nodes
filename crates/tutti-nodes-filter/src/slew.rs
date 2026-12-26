//! The slew node: a one-pole smoother with a time to rise and a time to fall.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::Follower;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_section::OnePoleState;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Ballistics, SampleRate, Seconds, Tail};

use crate::design::GRID;

/// The cells an app writes to move a [`Slew`]; clones share the cells.
///
/// Each time is kept from zero up; zero follows the signal at once.
#[derive(Clone, Debug, Controls)]
pub struct SlewControls {
    /// The time constant while the signal is above the output. A control input moves it in
    /// octaves.
    pub rise: Param<Seconds>,
    /// The time constant while the signal is at or under the output. A control input moves it in
    /// octaves.
    pub fall: Param<Seconds>,
}

/// A one-pole smoother of a signal with a time constant to rise and another to fall, over
/// tutti-dsp-dynamics' `Follower`: a slew for a control signal, or a lag for audio. It follows the
/// signal itself, sign and all, not its level.
///
/// Each frame the output moves a fixed fraction of the way to the input, so after a time constant it
/// has covered `1 - 1/e` of the way to a steady input. It is not a rate limiter: the step is
/// proportional to the distance.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the rise control input, mono, an offset in octaves;
/// 3. audio input 2: the fall control input, mono, an offset in octaves;
/// 4. audio output 0: the smoothed signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The times are read at every frame that is a multiple of [`GRID`] (counted from
/// frame 0 of the graph's outputs, so the output does not depend on where the blocks were cut), and
/// a new time acts at once: the output does not jump, since only its rate changes.
///
/// # Latency and idle
///
/// There is no latency. Every channel starts at 0. A frame that is not finite leaves the output
/// where it was. The node reports idle once the signal and both control inputs are silent and one
/// frame of silence leaves every channel as it is: at 0, which a falling output comes to when it is
/// negligibly small, or, under a time so long that its step is 0, where the sound left it, which the
/// node then names ([`Io::rest_audio`](tutti_graph_node::Io::rest_audio)). A write of a time wakes
/// it.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_filter::Slew;
/// use tutti_units::Seconds;
///
/// let (mut slew, controls) =
///     Slew::<f32>::new(ChannelMap::MONO, Seconds::new(0.001), Seconds::new(0.05));
/// controls.fall.store(Seconds::new(0.2));
/// let (declaration, _processor) = prepare_alone(&mut slew, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Slew<F> {
    map: ChannelMap,
    rise: Param<Seconds>,
    fall: Param<Seconds>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Slew<F> {
    /// A slew of `map` with a rise of `rise` and a fall of `fall`, and the cells that move them.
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
            idle: Idle::new(Tail::Unknown),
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
