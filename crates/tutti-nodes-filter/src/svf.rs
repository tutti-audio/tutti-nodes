//! The state-variable filter node.

use crate::design::{GRID, Response, cutoff_range, design};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_section::{Filter, Svf as Design, SvfCoefficients};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::{Aimed, Control, Grid, Offset, run_range};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Hz, Q, SampleRate, Samples, Tail};

/// The cells an app writes to move a [`Svf`]; clones share the cells.
///
/// The cutoff is clamped to [`MIN_CUTOFF`](crate::MIN_CUTOFF) up to the upper edge of the dsp
/// design's `Svf::cutoff_range` at the sample rate, and the resonance to its `Svf::MIN_Q` up to
/// `Svf::MAX_Q`, where the filter reads them, after the
/// control input has moved them; a cell keeps what was written.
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
/// The filter is aimed at every frame that is a multiple of [`GRID`] (counted from frame 0 of the
/// graph's outputs, so the output does not depend on where the blocks were cut), at the value each
/// control has at that frame, and the dsp `Filter` ramps to it in [`GRID`] frames. A block that
/// starts between two points begins with a stretch that keeps the aim of the block before. A
/// control input that is NaN or infinite at that frame moves nothing. The design is made again
/// only when a value it is made from moved, so a filter whose control inputs are silent and whose
/// cells stay put is not redesigned.
///
/// # Latency, tail and idle
///
/// The latency is the dsp `Filter`'s (none). With the signal and both control inputs silent for
/// the filter's tail to 120 dB down (`Filter::tail`) the node reports idle, and clears the
/// filter's state in that call, so that the calls the renderer then skips and calls that would
/// have filtered silence give the same bits. The first call after a skip takes the filter to its
/// aim at once, as the calls it missed would have let it finish.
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

impl<F: Float> Svf<F> {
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

impl<F: Float> Node<F> for Svf<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = config.sample_rate();
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let cutoff = Control::declare(
            &mut ports,
            self.cutoff.clone(),
            Offset::Octaves,
            cutoff_range(*Design::<F>::cutoff_range(rate).end()),
        );
        let resonance = Control::declare(
            &mut ports,
            self.resonance.clone(),
            Offset::Linear,
            Design::<F>::MIN_Q..=Design::<F>::MAX_Q,
        );
        let out = ports.audio_output(self.map);
        let aimed = [cutoff.value(), resonance.value()];
        let initial = design::<F>(self.response, aimed[0], aimed[1], rate);
        let filter = Filter::new(self.map.channels(), initial, Samples::new(GRID));
        ports.set_latency(filter.latency());
        let processor = SvfProcessor {
            response: self.response,
            rate,
            filter,
            aimed: Aimed::new(aimed),
            idle: Idle::new(Tail::Unknown),
            signal,
            cutoff,
            resonance,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct SvfProcessor<F: Float> {
    response: Response,
    rate: SampleRate,
    filter: Filter<SvfCoefficients<F>>,
    aimed: Aimed<2>,
    idle: Idle,
    signal: AudioInput,
    cutoff: Control<Hz>,
    resonance: Control<Q>,
    out: AudioOutput,
}

impl<F: Float> Processor<F> for SvfProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let resumed = self.idle.resumed();
        let (first, frames) = (io.output_frame(), io.block_frames());
        let quiet;
        {
            let (inputs, mut outputs) = io.audio();
            quiet = inputs.is_silent(self.signal)
                && self.cutoff.is_silent(&inputs)
                && self.resonance.is_silent(&inputs);
            let input = inputs.get(self.signal);
            let mut output = outputs.get_mut(self.out);
            for cell in Grid::new(GRID).cells(first, frames) {
                let start = cell.range.start;
                let first_after_skip = resumed && start == 0;
                if cell.on_grid || first_after_skip {
                    let values = [
                        self.cutoff.at(&inputs, start),
                        self.resonance.at(&inputs, start),
                    ];
                    if self.aimed.moved(values) {
                        self.filter.retarget(design(
                            self.response,
                            values[0],
                            values[1],
                            self.rate,
                        ));
                    }
                    if first_after_skip {
                        self.filter.jump_to_target();
                    }
                }
                run_range(&input, &mut output, cell.range, |block| {
                    self.filter.process(block)
                });
            }
        }
        if quiet {
            self.idle.set_tail(self.filter.tail(Idle::FLOOR));
        }
        if self.idle.rest(quiet, frames, || self.filter.reset()) {
            io.report_idle();
        }
    }
}
