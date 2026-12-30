//! The brickwall node.

use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::{
    Brickwall as Runner, BrickwallControls as RunnerControls, BrickwallSignals, MAX_THRESHOLD,
};
use tutti_dsp_interpolation::Offset;
use tutti_graph_controls::{Control, DesignedValues, Grid, Ports, run_range};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_units::Db;

/// The frames between two reads of the cell, at every frame that is a multiple of it.
const GRID: usize = 16;

/// The knob of a [`Brickwall`].
///
/// Clones are the same knob, so any thread can have one.
#[derive(Clone, Debug, Controls)]
pub struct BrickwallControls {
    /// The level no sample passes, in dB: 0 dB is full scale. A control input adds dB.
    ///
    /// It is kept from -144 dB (silence) to 400 dB.
    pub ceiling: Param<Db>,
}

/// A hard clip: cuts off whatever is louder than a ceiling.
///
/// Every sample of every channel is limited to plus or minus the ceiling, and quieter ones pass
/// untouched. Cutting the tops off a wave is heard as distortion. To turn the volume down instead,
/// use a [`Limiter`](crate::Limiter). A brickwall after a limiter makes the ceiling a guarantee.
///
/// The ceiling starts at 0 dB.
///
/// # Examples
///
/// A ceiling of -6 dB, about one half:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_dynamics::Brickwall;
/// use tutti_units::Db;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut wall, knobs) = Brickwall::<f32>::new(ChannelMap::MONO);
/// knobs.ceiling.store(Db::new(-6.0206));
///
/// let mut rig = NodeRig::prepare(&mut wall, RenderConfig::default())?;
/// let [signal, _ceiling] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0)[..3].copy_from_slice(&[0.25, 0.75, -2.0]);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(3), start)?;
///
/// let played = rig.audio_output(out).plane(0);
/// assert_eq!(played[0], 0.25); // quiet: unchanged
/// assert!((played[1] - 0.5).abs() < 1e-4 && (played[2] + 0.5).abs() < 1e-4); // cut
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the ceiling control input, mono: dB to add |
/// | audio output 0 | the result, with the signal's channels |
///
/// # Latency, tail and idle
///
/// A clip has no memory, so there is no latency and no tail. The node rests at the first silent
/// block. The ceiling does not glide.
#[derive(Debug)]
pub struct Brickwall<F> {
    map: ChannelMap,
    ceiling: Param<Db>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Brickwall<F> {
    /// Creates a brickwall for a signal with the channels of `map`, and the knob that moves it.
    ///
    /// See [`Brickwall`] for an example.
    #[must_use]
    pub fn new(map: ChannelMap) -> (Self, BrickwallControls) {
        let controls = BrickwallControls {
            ceiling: Param::new(Db::UNITY),
        };
        let node = Self {
            map,
            ceiling: controls.ceiling.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp controls for the ceiling.
fn aim([ceiling]: [f64; 1]) -> RunnerControls {
    RunnerControls {
        ceiling: Db::new(ceiling),
    }
}

impl<F: Float> Node<F> for Brickwall<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let ceiling = Control::declare(
            &mut ports,
            self.ceiling.clone(),
            Offset::Linear,
            Db::FLOOR..=MAX_THRESHOLD,
        );
        let out = ports.audio_output(self.map);
        let designed = [ceiling.value()];
        let mut wall = Runner::new(self.map.channels());
        wall.retarget_clamped(&aim(designed));
        let latency = wall.latency();
        ports.set_latency(latency);
        let processor = BrickwallProcessor {
            wall,
            designed: DesignedValues::new(designed),
            idle: Idle::new(latency, wall.tail(Idle::FLOOR)),
            signal,
            ceiling,
            out,
        };
        Ok(ports.finish(processor))
    }
}

struct BrickwallProcessor<F: Float> {
    wall: Runner<F>,
    designed: DesignedValues<1>,
    idle: Idle,
    signal: AudioInput,
    ceiling: Control<Db>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for BrickwallProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once.
        let adding = self.idle.is_first_call() && first.get() > 0;
        let _ = self.idle.start_block(first, frames);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal) && self.ceiling.is_silent(&inputs);
            let signal = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                if cell.on_grid || (adding && cell.range.start == 0) {
                    let values = [self.ceiling.value()];
                    if self.designed.update(values) {
                        self.wall.retarget_clamped(&aim(values));
                    }
                }
                let signals = BrickwallSignals {
                    ceiling: self.ceiling.modulation(&inputs, cell.range.clone()),
                };
                run_range(&signal, &mut output, cell.range, |block| {
                    self.wall.process(signals, block)
                });
            }
        }
        if self.idle.rest(quiet, frames, || ()) {
            io.report_idle();
        }
    }
}
