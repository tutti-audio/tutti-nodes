//! The state-variable filter node.

use crate::design::{GRID, Response, clamp_cutoff, clamp_resonance, design};
use core::marker::PhantomData;
use std::ops::Range;
use tutti_buffers::{Block, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_interpolation::Lerp;
use tutti_dsp_section::{Filter, Section, SvfCoefficients};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::Offset;
use tutti_nodes_idle::RingOut;
use tutti_param::Param;
use tutti_units::{Db, Hz, Q, SampleRate, Samples, Tail};

/// How far down the filter's ring-out is followed before it reports idle: below the resolution of
/// an `f32` sample of full scale, so that the report cuts nothing a listener or a downstream node
/// could tell from silence.
const IDLE_FLOOR: Db = Db::new(-120.0);

/// The cells an app writes to move a [`Svf`]; clones share the cells.
///
/// The cutoff is clamped to [`MIN_CUTOFF`](crate::MIN_CUTOFF) up to
/// [`MAX_CUTOFF_OF_RATE`](crate::MAX_CUTOFF_OF_RATE) of the sample rate, and the resonance to
/// [`MIN_RESONANCE`](crate::MIN_RESONANCE) up to [`MAX_RESONANCE`](crate::MAX_RESONANCE), where
/// the filter reads them, after the control input has moved them; a cell keeps what was written.
#[derive(Clone, Debug)]
pub struct SvfControls {
    /// The cutoff or centre frequency. A control input moves it in octaves.
    pub cutoff: Param<Hz>,
    /// The quality factor. A control input moves it linearly.
    pub resonance: Param<Q>,
}

/// A state-variable filter over tutti-dsp-section's trapezoidal design, of a response and a
/// width chosen when it is built.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the cutoff control input, mono, an offset in octaves;
/// 3. audio input 2: the resonance control input, mono, an offset added to the resonance;
/// 4. audio output 0: the filtered signal, of the signal's map.
///
/// The signal has a port of its input and one of its output, not an in-place port, because the
/// dsp `Filter` reads one block and writes another and has no in-place form. A control input left
/// unwired reads silence, which moves nothing.
///
/// # Controls
///
/// While both control inputs read silence the filter is retargeted once per block, to the cells'
/// values, and the dsp `Filter` ramps to them in [`GRID`] frames. Otherwise it is retargeted every
/// [`GRID`] frames, from the start of the block, at the value each control input has at the first
/// frame of the stretch. A control input that is NaN or infinite at that frame moves nothing.
///
/// # Latency, tail and idle
///
/// The latency is the dsp `Filter`'s (none). With the signal and both control inputs silent for
/// the time the filter's ring-out takes to fall 120 dB the node reports idle, and clears the filter's state in that call, so that
/// the calls the renderer then skips and calls that would have filtered silence give the same
/// bits.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_filter::{Response, Svf};
/// use tutti_units::{Hz, Q};
///
/// let (mut filter, controls) = Svf::<f32>::new(
///     ChannelMap::STEREO,
///     Response::LowPass,
///     Hz::new(1_000.0),
///     Q::BUTTERWORTH,
/// );
/// controls.cutoff.store(Hz::new(2_000.0));
/// let (declaration, _processor) = filter.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Svf<F> {
    map: ChannelMap,
    response: Response,
    cutoff: Param<Hz>,
    resonance: Param<Q>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float + Lerp> Svf<F> {
    /// A filter of `response` over `map`, at `cutoff` and `resonance`, and the cells that move
    /// them.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        response: Response,
        cutoff: Hz,
        resonance: Q,
    ) -> (Self, SvfControls) {
        let controls = SvfControls {
            cutoff: Param::new(cutoff),
            resonance: Param::new(resonance),
        };
        let node = Self {
            map,
            response,
            cutoff: controls.cutoff.clone(),
            resonance: controls.resonance.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float + Lerp> Node<F> for Svf<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = config.sample_rate();
        let initial = design::<F>(
            self.response,
            clamp_cutoff(self.cutoff.load().get(), rate),
            clamp_resonance(self.resonance.load().get()),
            rate,
        )
        .map_err(PrepareError::failed)?;
        let filter = Filter::new(self.map.channels(), initial, Samples::new(GRID));
        let declaration = Declaration::builder()
            .latency(filter.latency())
            .audio_input(self.map)
            .audio_input(ChannelMap::MONO)
            .audio_input(ChannelMap::MONO)
            .audio_output(self.map)
            .build()?;
        let [signal, cutoff_in, resonance_in] = declaration.audio_inputs().indices()?;
        let [out] = declaration.audio_outputs().indices()?;
        let processor = SvfProcessor {
            response: self.response,
            cutoff: self.cutoff.clone(),
            resonance: self.resonance.clone(),
            rate,
            filter,
            ring: RingOut::new(Tail::Unknown),
            resumed: false,
            signal,
            cutoff_in,
            resonance_in,
            out,
        };
        Ok((declaration, Box::new(processor)))
    }
}

struct SvfProcessor<F: Float + Lerp> {
    response: Response,
    cutoff: Param<Hz>,
    resonance: Param<Q>,
    rate: SampleRate,
    filter: Filter<SvfCoefficients<F>>,
    ring: RingOut,
    /// Whether the last call reported idle, so this one may be the first after a skip.
    resumed: bool,
    signal: AudioInput,
    cutoff_in: AudioInput,
    resonance_in: AudioInput,
    out: AudioOutput,
}

impl<F: Float + Lerp> SvfProcessor<F> {
    /// Aims the filter at the cells moved by `cutoff_offset` octaves and `resonance_offset`.
    fn aim(&mut self, cutoff: f64, resonance: f64, cutoff_offset: f64, resonance_offset: f64) {
        let cutoff = Offset::Octaves.apply(cutoff, cutoff_offset);
        let resonance = Offset::Linear.apply(resonance, resonance_offset);
        let design = design::<F>(
            self.response,
            clamp_cutoff(cutoff, self.rate),
            clamp_resonance(resonance),
            self.rate,
        );
        if let Ok(design) = design {
            self.filter.retarget(design);
        }
    }

    /// Filters the frames `range` of `input` into `output`; silence if the filter refuses them.
    fn filter(
        &mut self,
        input: &Planes<'_, F>,
        output: &mut PlanesMut<'_, F>,
        range: Range<usize>,
    ) {
        let done = match Block::new(input.slice(range.clone()), output.slice_mut(range.clone())) {
            Ok(mut block) => self.filter.process(&mut block).is_ok(),
            Err(_) => false,
        };
        if !done {
            output.slice_mut(range).silence();
        }
    }
}

impl<F: Float + Lerp> Processor<F> for SvfProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let frames = io.block_frames();
        let signal_silent = io.audio_input_is_silent(self.signal);
        let controls_silent =
            io.audio_input_is_silent(self.cutoff_in) && io.audio_input_is_silent(self.resonance_in);
        let (cutoff, resonance) = (self.cutoff.load().get(), self.resonance.load().get());
        let resumed = core::mem::take(&mut self.resumed);
        {
            let (inputs, mut outputs) = io.audio();
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            if controls_silent {
                self.aim(cutoff, resonance, 0.0, 0.0);
                if resumed {
                    self.filter.jump_to_target();
                }
                self.filter(&input, &mut output, 0..frames.get());
            } else {
                let cutoff_in = inputs.get(self.cutoff_in);
                let resonance_in = inputs.get(self.resonance_in);
                for start in (0..frames.get()).step_by(GRID) {
                    self.aim(
                        cutoff,
                        resonance,
                        cutoff_in.plane(0)[start].into(),
                        resonance_in.plane(0)[start].into(),
                    );
                    if resumed && start == 0 {
                        self.filter.jump_to_target();
                    }
                    self.filter(&input, &mut output, start..(start + GRID).min(frames.get()));
                }
            }
        }
        let quiet = signal_silent && controls_silent;
        if quiet {
            self.ring.set_tail(self.filter.target().tail(IDLE_FLOOR));
        }
        if self.ring.after(quiet, frames) {
            self.filter.reset();
            self.resumed = true;
            io.report_idle();
        }
    }
}
