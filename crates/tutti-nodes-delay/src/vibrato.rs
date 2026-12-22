//! The vibrato: a delay line read at a delay that sweeps a pitch.

use crate::GRID;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_delay_line::{DelayTime, InterpolationMode};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_time_varying_delay::{
    ModulatedDelay, ModulatedDelayLayout, ModulatedDelaySignals, Sweep,
};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Aimed, Control, Grid, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Cents, Hz, Samples, Seconds, Tail};

/// The longest delay the line holds, which no centre and depth of the controls' ranges pass.
const LONGEST: DelayTime = DelayTime::new(Seconds::new(0.05)).unwrap();

/// The largest centre: the line less a depth of 20 ms, which the swing of 100 cents holds down to
/// a rate of about 0.5 Hz.
const MAX_CENTRE: Seconds = Seconds::new(0.03);

/// The largest swing.
const MAX_SWING: Cents = Cents::new(100.0);

/// The fastest rate.
const MAX_RATE: Hz = Hz::new(20.0);

/// The cells an app writes to move a [`Vibrato`]; clones share the cells.
///
/// The centre is clamped to `0..=30` ms, the swing to `0..=100` cents and the rate to `0..=20` Hz,
/// where the delay reads them, after the control input has moved them; a cell keeps what was
/// written.
#[derive(Clone, Debug)]
pub struct VibratoControls {
    /// The delay the sweep is centred on. A control input adds seconds.
    pub centre: Param<Seconds>,
    /// The peak rise of the pitch, which sets how far the delay moves either side of the centre.
    /// A control input adds cents.
    pub swing: Param<Cents>,
    /// How fast the pitch swings. A control input moves it in octaves: +1 doubles it.
    pub rate: Param<Hz>,
}

/// A vibrato over tutti-dsp-time-varying-delay: the signal alone, delayed by a time that an
/// oscillator sweeps, so that its pitch swings, with no feedback.
///
/// A delay `d(t)` reads the input at the rate `1 - d'(t)`, so the sweep `centre + D sin(2 pi r t)`
/// swings the pitch between `1 +- 2 pi r D`, and the depth `D` is the one that gives the pitch
/// the peak rise `swing`: `D = (2^(swing / 1200) - 1) / (2 pi rate)` (the dsp's `Sweep::vibrato`).
/// The node therefore has a swing in cents where [`SweptDelay`](crate::SweptDelay) has a depth in
/// seconds, and no feedback, which makes it a type of its own. The channels share one oscillator
/// phase, because a swing that moved between channels would be a chorus.
///
/// The output is the delayed signal alone; a vibrato is wet only. The centre should be at least
/// the depth, or the bottom of the sweep is flat and the pitch at its peak distorted.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the centre control input, mono, an offset in seconds;
/// 3. audio input 2: the swing control input, mono, an offset in cents;
/// 4. audio input 3: the rate control input, mono, an offset in octaves;
/// 5. audio output 0: the delayed signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The line is built in `prepare` for 50 ms. The centre ranges over `0..=30` ms, the swing over
/// `0..=100` cents and the rate over `0..=20` Hz; a swing of zero or a rate of zero is a plain delay
/// at the centre. The depth of a swing at a slow rate is large (100 cents at 0.5 Hz is 19 ms), and
/// the dsp keeps the sweep inside the line, so under about 0.5 Hz a swing of 100 cents is less
/// than it says.
///
/// The delay is aimed at every frame that is a multiple of [`GRID`], counted from frame 0 of the
/// graph's outputs, at the value each control has at that frame. The centre and the depth move
/// at no more than the dsp's `DELAY_SLEW`, an eighth of a frame of delay per frame; the
/// oscillator itself is the effect and is not limited. The design is made again only when a value
/// it is made from moved.
///
/// # Latency, tail and idle
///
/// The latency is none: the sweep is the effect and not processing delay. The node reports idle
/// and moves its oscillator on by the frames it was skipped, as [`SweptDelay`](crate::SweptDelay)
/// does: the three control inputs and the signal must be silent, and the node reports when the
/// dsp's tail (`ModulatedDelay::tail` to `Idle::FLOOR`, 120 dB down) has run or the line is exactly
/// at rest (`ModulatedDelay::is_at_rest`), whichever comes first.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_delay::Vibrato;
/// use tutti_units::{Cents, Hz, Seconds};
///
/// let (mut vibrato, controls) = Vibrato::<f32>::new(
///     ChannelMap::STEREO,
///     Seconds::new(0.002),
///     Cents::new(50.0),
///     Hz::new(5.0),
/// );
/// controls.swing.store(Cents::new(30.0));
/// let (declaration, _processor) = vibrato.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 4);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Vibrato<F> {
    map: ChannelMap,
    centre: Param<Seconds>,
    swing: Param<Cents>,
    rate: Param<Hz>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Vibrato<F> {
    /// A vibrato over `map` around `centre`, of the pitch swing `swing` at `rate`, and the cells
    /// that move them.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        centre: Seconds,
        swing: Cents,
        rate: Hz,
    ) -> (Self, VibratoControls) {
        let controls = VibratoControls {
            centre: Param::new(centre),
            swing: Param::new(swing),
            rate: Param::new(rate),
        };
        let node = Self {
            map,
            centre: controls.centre.clone(),
            swing: controls.swing.clone(),
            rate: controls.rate.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The dsp sweep for the centre, the swing and the rate, in that order.
fn aim(values: [f64; 3]) -> Sweep {
    Sweep::vibrato_clamped(
        Seconds::new(values[0]),
        Cents::new(values[1]),
        Hz::new(values[2]),
    )
}

impl<F: Float> Node<F> for Vibrato<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let centre = Control::declare(
            &mut ports,
            self.centre.clone(),
            Offset::Linear,
            Seconds::ZERO..=MAX_CENTRE,
        );
        let swing = Control::declare(
            &mut ports,
            self.swing.clone(),
            Offset::Linear,
            Cents::new(0.0)..=MAX_SWING,
        );
        let rate = Control::declare(
            &mut ports,
            self.rate.clone(),
            Offset::Octaves,
            Hz::new(0.0)..=MAX_RATE,
        );
        let out = ports.audio_output(self.map);
        let aimed = [centre.value(), swing.value(), rate.value()];
        let layout = ModulatedDelayLayout::new(
            self.map.channels(),
            config.sample_rate(),
            LONGEST,
            Samples::new(GRID),
        )
        .with_interpolation(InterpolationMode::CubicHermite);
        let delay = ModulatedDelay::new(&layout, &aim(aimed));
        ports.set_latency(delay.latency());
        let processor = VibratoProcessor {
            delay,
            aimed: Aimed::new(aimed),
            idle: Idle::new(Tail::Unknown),
            signal,
            centre,
            swing,
            rate,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct VibratoProcessor<F: Float> {
    delay: ModulatedDelay<F>,
    aimed: Aimed<3>,
    idle: Idle,
    signal: AudioInput,
    centre: Control<Seconds>,
    swing: Control<Cents>,
    rate: Control<Hz>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for VibratoProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let resumed = self.idle.resumed();
        let (first, frames) = (io.output_frame(), io.block_frames());
        let skipped = self.idle.skipped(first, frames);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.centre.is_silent(&inputs)
                && self.swing.is_silent(&inputs)
                && self.rate.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                if resumed && start == 0 {
                    // The calls that were skipped ran on silent control inputs: the sweep is at the
                    // cells' values, and its oscillator is the skipped frames on.
                    let rest = [self.centre.value(), self.swing.value(), self.rate.value()];
                    self.delay.retarget(&aim(rest));
                    self.delay.jump_to_target();
                    self.delay.advance(skipped);
                    self.aimed = Aimed::new(rest);
                }
                if cell.on_grid {
                    let values = [
                        self.centre.at(&inputs, start),
                        self.swing.at(&inputs, start),
                        self.rate.at(&inputs, start),
                    ];
                    if self.aimed.moved(values) {
                        self.delay.retarget(&aim(values));
                    }
                }
                // Signals of zeros: the control inputs reach the delay through its targets. A cell
                // of the grid is at most `GRID` frames.
                let zeros = [F::ZERO; GRID];
                let still = Modulation {
                    law: Offset::Linear,
                    frames: &zeros,
                };
                let signals = ModulatedDelaySignals {
                    centre: still,
                    depth: still,
                    rate: still,
                    feedback: still,
                };
                run_range(&input, &mut output, cell.range, |block| {
                    self.delay.process(signals, block)
                });
            }
        }
        if quiet {
            self.idle.set_tail(self.delay.tail(Idle::FLOOR));
        }
        if self.idle.rest_at(
            quiet,
            frames,
            &mut self.delay,
            ModulatedDelay::is_at_rest,
            ModulatedDelay::reset,
        ) {
            io.report_idle();
        }
    }
}
