//! The transient shaper node.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::{
    GAIN_RAMP, TransientControls as RunnerControls, TransientShaper as Runner, TransientSignals,
    TransientTimes,
};
use tutti_graph_controls::{Control, DesignedValues, Grid, LinearLaw, Ports, run_range};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::{Db, Tail};

/// The frames between two reads of the cells, at every frame that is a multiple of it.
const GRID: usize = 16;

/// The knobs of a [`TransientShaper`].
///
/// Clones are the same knobs, so any thread can have them. Each is kept within 24 dB either way.
#[derive(Clone, Debug, Controls)]
pub struct TransientControls {
    /// How much louder or softer the start of each note is made, in dB. A control input adds dB.
    pub attack: Param<Db>,
    /// How much louder or softer the fading part of each note is made, in dB.
    ///
    /// Turning it down removes some room sound. A control input adds dB.
    pub sustain: Param<Db>,
}

/// Makes the hit at the start of each note stronger or weaker.
///
/// Turn the *attack* up to make drums punchier, or down to soften them. It reacts to whether the
/// sound is rising or falling, not to how loud it is, so it works the same on quiet and loud takes.
///
/// It starts with both amounts at 0 dB, which changes nothing.
///
/// # Examples
///
/// A sound that starts from silence is a hit. With more attack it starts louder, and once it holds
/// steady it is back to its own level:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_dynamics::{TransientShaper, TransientTimes};
/// use tutti_units::Db;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut shaper, knobs) =
///     TransientShaper::<f32>::new(ChannelMap::MONO, TransientTimes::default());
/// knobs.attack.store(Db::new(6.0));
///
/// let mut rig = NodeRig::prepare(&mut shaper, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<3>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0).fill(0.25);
///
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(512), start)?;
/// assert!(rig.audio_output(out).plane(0)[100] > 0.3); // the hit is louder
///
/// for block in 1..40 {
/// #     let start = OutputFrame::new(Frame::new(block * 512), Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(512), start)?;
/// }
/// assert!((rig.audio_output(out).plane(0)[511] - 0.25).abs() < 0.001); // steady again
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | then | a mono control input each: attack, sustain |
/// | audio output 0 | the result, with the signal's channels |
///
/// There is no side-chain. The control inputs act at every sample, and the knobs glide over 5 ms.
///
/// # Latency, tail and idle
///
/// There is no latency. The node rests after silence, once its slower level measure has died away
/// and any glide is over.
///
/// # How the gain is found
///
/// The node follows the level twice, quickly (`f`) and slowly (`s`), with the two
/// [`TransientTimes`]. One gain, from the loudest channel, applies to all channels. In dB it is:
///
/// - `attack * (1 - s / f)` while `f > s`, the start of a note,
/// - `sustain * (1 - f / s)` while `s > f`, its fade,
/// - 0 while they are equal.
#[derive(Debug)]
pub struct TransientShaper<F> {
    map: ChannelMap,
    times: TransientTimes,
    attack: Param<Db>,
    sustain: Param<Db>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> TransientShaper<F> {
    /// Creates a transient shaper for a signal with the channels of `map`, and the knobs that move
    /// it.
    ///
    /// `times` says how quickly and how slowly the level is followed; [`TransientTimes::default`]
    /// is 1 ms and 30 ms. See [`TransientShaper`] for an example.
    #[must_use]
    pub fn new(map: ChannelMap, times: TransientTimes) -> (Self, TransientControls) {
        let controls = TransientControls {
            attack: Param::new(Db::UNITY),
            sustain: Param::new(Db::UNITY),
        };
        let node = Self {
            map,
            times,
            attack: controls.attack.clone(),
            sustain: controls.sustain.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for the attack and the sustain, in that order.
fn aim(values: [f64; 2]) -> RunnerControls {
    let [attack, sustain] = values;
    RunnerControls {
        attack: Db::new(attack),
        sustain: Db::new(sustain),
    }
}

impl<F: Float> Node<F> for TransientShaper<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let amount = -RunnerControls::MAX_AMOUNT..=RunnerControls::MAX_AMOUNT;
        let attack = Control::declare(&mut ports, self.attack.clone(), LinearLaw, amount.clone());
        let sustain = Control::declare(&mut ports, self.sustain.clone(), LinearLaw, amount);
        let out = ports.audio_output(self.map);
        let designed = [attack.value(), sustain.value()];
        let mut shaper = Runner::new(
            self.map.channels(),
            rate,
            self.times,
            GAIN_RAMP.to_samples_ceil(rate),
        );
        shaper.retarget_clamped(&aim(designed));
        shaper.jump_to_target();
        let latency = shaper.latency();
        ports.set_latency(latency);
        let processor = TransientProcessor {
            shaper,
            designed: DesignedValues::new(designed),
            idle: Idle::new(latency, Tail::Unknown),
            signal,
            attack,
            sustain,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct TransientProcessor<F: Float> {
    shaper: Runner<F>,
    designed: DesignedValues<2>,
    idle: Idle,
    signal: AudioInput,
    attack: Control<Db>,
    sustain: Control<Db>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for TransientProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        self.shaper.advance(self.idle.start_block(first, frames));
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.attack.is_silent(&inputs)
                && self.sustain.is_silent(&inputs);
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                let at_once = adding && start == 0;
                if cell.on_grid || at_once {
                    let values = [self.attack.value(), self.sustain.value()];
                    if self.designed.update(values) {
                        self.shaper.retarget_clamped(&aim(values));
                    }
                    if at_once {
                        self.shaper.jump_to_target();
                    }
                }
                let range = cell.range;
                let signals = TransientSignals {
                    attack: self.attack.modulation(&inputs, range.clone()),
                    sustain: self.sustain.modulation(&inputs, range.clone()),
                };
                run_range(&signal, &mut output, range, |block| {
                    self.shaper.process(signals, block)
                });
            }
        }
        if quiet {
            self.idle.set_tail(self.shaper.tail(Idle::FLOOR));
        }
        // The clear takes a ramp to its aim at once: it waits for the ramp.
        self.idle.set_ramping(self.shaper.is_ramping());
        // Cleared once: `advance` moves the amounts of a cleared shaper on.
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.shaper,
            |_| false,
            // A reset would end a glide.
            |shaper| {
                if !shaper.is_ramping() {
                    shaper.reset();
                }
            },
        ) {
            io.report_idle();
        }
    }
}
