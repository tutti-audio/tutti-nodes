//! The vibrato: a delay line read at a delay that sweeps a pitch.

use crate::GRID;
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_delay_line::{DelayTime, InterpolationMode};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_time_varying_delay::{ModulatedDelayLayout, Vibrato as Engine, VibratoSignals};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Aimed, Control, Grid, Ports, run_range};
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
/// The centre is clamped to `0..=30` ms, the swing to `0..=100` cents and the rate to `0..=20` Hz
/// where the delay reads them; a cell keeps what was written. What a control input adds is bounded
/// by the delay alone: the centre and the depth stay inside the 50 ms line, a swing or a rate under
/// zero is zero, and the rate stays under half a cycle a frame.
#[derive(Clone, Debug)]
pub struct VibratoControls {
    /// The delay the sweep is centred on. A control input adds seconds, frame by frame.
    pub centre: Param<Seconds>,
    /// The peak rise of the pitch, which sets how far the delay moves either side of the centre.
    /// A control input adds cents, frame by frame.
    pub swing: Param<Cents>,
    /// How fast the pitch swings. A control input moves it in octaves, frame by frame: +1 doubles
    /// it.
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
/// The delay is aimed at the three cells at every frame that is a multiple of [`GRID`], counted
/// from frame 0 of the graph's outputs, and the design is made again only when a cell moved. A
/// centre, or the depth of a swing and a rate, written to a cell moves at no more than the dsp's
/// `DELAY_SLEW`, an eighth of a frame of delay per frame; the oscillator itself is the effect and is
/// not limited.
///
/// A control input is read at every frame and added to its cell's value
/// ([`Control::modulation`](tutti_nodes_control::Control::modulation), the dsp's `VibratoSignals`):
/// it is never ramped. The depth of a frame is the one that the swing and the rate of that frame
/// give, so the pitch keeps the swing it is told while the rate moves, and the oscillator's phase at
/// a frame is the sum of the steps of the frames before it. A frame that is not finite moves
/// nothing.
///
/// # Latency, tail and idle
///
/// The latency is none: the sweep is the effect and not processing delay. The node reports idle
/// when the three control inputs and the signal are silent and the dsp's tail (`Vibrato::tail` to
/// `Idle::FLOOR`, 120 dB down) has run or the line is exactly at rest (`Vibrato::is_at_rest`),
/// whichever comes first. A write to a cell wakes a skipped node, which moves its oscillator on by
/// the frames skipped before it reads the cell, as [`SweptDelay`](crate::SweptDelay) does. The
/// oscillator is at phase 0 at frame 0 of the graph's outputs: a node first called past it takes
/// the frames before as skipped.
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

/// The centre, the swing and the rate, in that order, as the dsp takes them.
fn controls(values: [f64; 3]) -> (Seconds, Cents, Hz) {
    (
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
        let mut ports = Ports::new();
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
        let (at, swung, speed) = controls(aimed);
        let delay = Engine::new(&layout, at, swung, speed);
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
        Ok(ports.finish(processor))
    }
}

struct VibratoProcessor<F: Float> {
    delay: Engine<F>,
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
        let (first, frames) = (io.output_frame(), io.block_frames());
        // A node first called past frame 0 takes its cells at once: the frames before it run on them.
        let adding = self.idle.is_first() && first.get() > 0;
        if adding {
            let values = [self.centre.value(), self.swing.value(), self.rate.value()];
            if self.aimed.moved(values) {
                let (at, swung, speed) = controls(values);
                self.delay.retarget(at, swung, speed);
            }
            self.delay.jump_to_target();
        }
        // The oscillator and the ramps run through the skipped frames before any cell is read, so a
        // woken node runs them on the values it had. The dsp's `advance` clears the line, so it is
        // asked only for frames that were skipped.
        let skipped = self.idle.skipped(first, frames);
        if skipped.get() > 0 {
            self.delay.advance(skipped);
        }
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
                if cell.on_grid {
                    let values = [self.centre.value(), self.swing.value(), self.rate.value()];
                    if self.aimed.moved(values) {
                        let (at, swung, speed) = controls(values);
                        self.delay.retarget(at, swung, speed);
                    }
                }
                let signals = VibratoSignals {
                    centre: self.centre.modulation(&inputs, cell.range.clone()),
                    swing: self.swing.modulation(&inputs, cell.range.clone()),
                    rate: self.rate.modulation(&inputs, cell.range.clone()),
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
            Engine::is_at_rest,
            Engine::reset,
        ) {
            io.report_idle();
        }
    }
}
