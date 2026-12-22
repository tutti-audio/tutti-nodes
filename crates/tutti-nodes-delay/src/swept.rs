//! The chorus and the flanger: a delay line read at a delay an oscillator sweeps.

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
use tutti_units::{Feedback, Hz, Phase, Samples, Seconds, Tail};

/// The fastest sweep the rate control allows. The dsp holds the oscillator's step under half a
/// cycle a frame; a sweep is slow, and this is a node's limit and not the dsp's.
pub(crate) const MAX_RATE: Hz = Hz::new(20.0);

/// The cells an app writes to move a [`SweptDelay`]; clones share the cells.
///
/// The centre and the depth are clamped to `0..=longest` (the longest delay the node was built
/// with), the rate to `0..=20` Hz and the feedback to `0..=0.99`, where the delay reads them, after
/// the control input has moved them; a cell keeps what was written.
#[derive(Clone, Debug)]
pub struct SweptDelayControls {
    /// The delay the sweep is centred on. A control input adds seconds.
    pub centre: Param<Seconds>,
    /// How far the delay moves either side of the centre, a time and not a fraction of it. A
    /// control input adds seconds.
    pub depth: Param<Seconds>,
    /// How fast the delay sweeps. A control input moves it in octaves: +1 doubles it.
    pub rate: Param<Hz>,
    /// How much of the delayed signal recirculates into the line. A control input adds to it.
    pub feedback: Param<Feedback>,
}

/// A delay line read at a delay that an oscillator sweeps, over tutti-dsp-time-varying-delay: a
/// chorus or a flanger, of a width chosen when it is built.
///
/// A chorus and a flanger are one structure with different numbers, so they are two constructors
/// of one type, [`chorus`](Self::chorus) and [`flanger`](Self::flanger), and [`new`](Self::new)
/// takes any numbers. The delay at frame `n` is `centre + depth * sin(2 pi (rate n / fs + c *
/// spread))` on channel `c`, with the oscillator at phase 0 at frame 0 of the graph's outputs.
///
/// The output is the delayed signal alone, the wet signal: the sum with the direct signal that
/// makes a chorus or a flanger is the graph's mix.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to the constructor;
/// 2. audio input 1: the centre control input, mono, an offset in seconds;
/// 3. audio input 2: the depth control input, mono, an offset in seconds;
/// 4. audio input 3: the rate control input, mono, an offset in octaves;
/// 5. audio input 4: the feedback control input, mono, an offset added to the feedback;
/// 6. audio output 0: the delayed signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The line is built in `prepare` for the `longest` delay the node was built with: the centre and
/// the depth each range over `0..=longest`, and a read past the line reads its end. The chorus
/// ([`chorus`](Self::chorus)) holds 50 ms and the flanger ([`flanger`](Self::flanger)) 10 ms.
///
/// The delay is aimed at every frame that is a multiple of [`GRID`] (counted from frame 0 of the
/// graph's outputs, so the output does not depend on where the blocks were cut), at the value each
/// control has at that frame. The centre and the depth move at no more than the dsp's
/// `DELAY_SLEW`, an eighth of a frame of delay per frame, because a delay that moves bends the
/// pitch it reads; the oscillator itself is the effect and is not limited. The rate keeps the
/// oscillator's phase, and the feedback reaches its value in [`GRID`] frames. The design is made
/// again only when a value it is made from moved.
///
/// # Latency, tail and idle
///
/// The latency is none: the sweep is the effect and not processing delay. With the signal and all
/// four control inputs silent the node reports idle when the dsp's tail (`ModulatedDelay::tail`
/// to `Idle::FLOOR`, 120 dB down) has run, clearing the line in that call, or when the line is
/// exactly at rest (`ModulatedDelay::is_at_rest`), clearing nothing, whichever comes first. A
/// cubic read at a feedback of 0.8 or more keeps more of the peak than the feedback in a pass that
/// moves, so its tail is `Tail::Unknown` and only the exact check reports. The oscillator
/// runs with the frames: the first call after a skip takes the controls to their cells' values
/// and moves the oscillator and the ramps on by the frames skipped (`ModulatedDelay::advance`),
/// so honouring a report and dropping it give the same bits. A rate written to the cell while the
/// node is skipped sweeps the whole skip at the new rate.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_delay::SweptDelay;
/// use tutti_units::{Hz, Seconds};
///
/// let (mut chorus, controls) = SweptDelay::<f32>::chorus(ChannelMap::STEREO);
/// controls.rate.store(Hz::new(0.8));
/// controls.depth.store(Seconds::new(0.003));
/// let (declaration, _processor) = chorus.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 5);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct SweptDelay<F> {
    map: ChannelMap,
    longest: DelayTime,
    spread: Phase,
    centre: Param<Seconds>,
    depth: Param<Seconds>,
    rate: Param<Hz>,
    feedback: Param<Feedback>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> SweptDelay<F> {
    /// A swept delay over `map` that holds up to `longest`, at the numbers of `sweep`, whose
    /// channel `c` has its oscillator `c * spread` cycles ahead of channel 0's, and the cells that
    /// move them. The delay reads with a cubic Hermite interpolation.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        longest: DelayTime,
        sweep: Sweep,
        spread: Phase,
    ) -> (Self, SweptDelayControls) {
        let controls = SweptDelayControls {
            centre: Param::new(sweep.centre),
            depth: Param::new(sweep.depth),
            rate: Param::new(sweep.rate),
            feedback: Param::new(sweep.feedback),
        };
        let node = Self {
            map,
            longest,
            spread,
            centre: controls.centre.clone(),
            depth: controls.depth.clone(),
            rate: controls.rate.clone(),
            feedback: controls.feedback.clone(),
            float: PhantomData,
        };
        (node, controls)
    }

    /// A chorus over `map`: a line of 50 ms swept around 10 ms by 5 ms at 1 Hz with a feedback of
    /// 0.3 (the dsp's `Sweep::CHORUS`), the channels a quarter cycle apart.
    #[must_use]
    pub fn chorus(map: ChannelMap) -> (Self, SweptDelayControls) {
        const LONGEST: DelayTime = DelayTime::new(Seconds::new(0.05)).unwrap();
        const SPREAD: Phase = Phase::new(0.25).unwrap();
        Self::new(map, LONGEST, Sweep::CHORUS, SPREAD)
    }

    /// A flanger over `map`: a line of 10 ms swept around 1 ms by 0.9 ms at 0.5 Hz with a feedback
    /// of 0.7 (the dsp's `Sweep::FLANGER`), the channels half a cycle apart.
    #[must_use]
    pub fn flanger(map: ChannelMap) -> (Self, SweptDelayControls) {
        const LONGEST: DelayTime = DelayTime::new(Seconds::new(0.01)).unwrap();
        const SPREAD: Phase = Phase::new(0.5).unwrap();
        Self::new(map, LONGEST, Sweep::FLANGER, SPREAD)
    }
}

/// The dsp sweep for the centre, the depth, the rate and the feedback, in that order. The dsp
/// clamps the centre and the depth into its line.
fn aim(values: [f64; 4]) -> Sweep {
    Sweep {
        centre: Seconds::new(values[0]),
        depth: Seconds::new(values[1]),
        rate: Hz::new(values[2]),
        feedback: Feedback::clamped(values[3]),
    }
}

impl<F: Float> Node<F> for SweptDelay<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let line = Seconds::ZERO..=self.longest.get();
        let centre = Control::declare(
            &mut ports,
            self.centre.clone(),
            Offset::Linear,
            line.clone(),
        );
        let depth = Control::declare(&mut ports, self.depth.clone(), Offset::Linear, line);
        let rate = Control::declare(
            &mut ports,
            self.rate.clone(),
            Offset::Octaves,
            Hz::ZERO..=MAX_RATE,
        );
        let feedback = Control::declare(
            &mut ports,
            self.feedback.clone(),
            Offset::Linear,
            Feedback::NEUTRAL..=Feedback::MAX_STABLE,
        );
        let out = ports.audio_output(self.map);
        let aimed = [
            centre.value(),
            depth.value(),
            rate.value(),
            feedback.value(),
        ];
        let layout = ModulatedDelayLayout::new(
            self.map.channels(),
            config.sample_rate(),
            self.longest,
            Samples::new(GRID),
        )
        .with_spread(self.spread)
        .with_interpolation(InterpolationMode::CubicHermite);
        let delay = ModulatedDelay::new(&layout, &aim(aimed));
        ports.set_latency(delay.latency());
        let processor = SweptDelayProcessor {
            delay,
            aimed: Aimed::new(aimed),
            idle: Idle::new(Tail::Unknown),
            signal,
            centre,
            depth,
            rate,
            feedback,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct SweptDelayProcessor<F: Float> {
    delay: ModulatedDelay<F>,
    aimed: Aimed<4>,
    idle: Idle,
    signal: AudioInput,
    centre: Control<Seconds>,
    depth: Control<Seconds>,
    rate: Control<Hz>,
    feedback: Control<Feedback>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for SweptDelayProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let resumed = self.idle.resumed();
        let (first, frames) = (io.output_frame(), io.block_frames());
        let skipped = self.idle.skipped(first, frames);
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.centre.is_silent(&inputs)
                && self.depth.is_silent(&inputs)
                && self.rate.is_silent(&inputs)
                && self.feedback.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                if resumed && start == 0 {
                    // The calls that were skipped ran on silent control inputs: the sweep is at the
                    // cells' values, and its oscillator is the skipped frames on.
                    let rest = [
                        self.centre.value(),
                        self.depth.value(),
                        self.rate.value(),
                        self.feedback.value(),
                    ];
                    self.delay.retarget(&aim(rest));
                    self.delay.jump_to_target();
                    self.delay.advance(skipped);
                    self.aimed = Aimed::new(rest);
                }
                if cell.on_grid {
                    let values = [
                        self.centre.at(&inputs, start),
                        self.depth.at(&inputs, start),
                        self.rate.at(&inputs, start),
                        self.feedback.at(&inputs, start),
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
