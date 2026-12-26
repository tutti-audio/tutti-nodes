//! The state-variable filter node.

use crate::design::{GRID, Response, cutoff_range, shape};
use crate::runner::{Aim, Engine, Runner};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelCount, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_section::{
    ModulatedSvf, ModulatedSvfSignals, Svf as Design, SvfControls as DspControls,
};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, Ports, Setting};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param, Stepped};
use tutti_units::{Hz, Latency, Q, SampleRate, Samples, Tail};

/// The cells an app writes to move a [`Svf`]; clones share the cells.
///
/// The cutoff is clamped to [`MIN_CUTOFF`](crate::MIN_CUTOFF) up to the upper edge of the dsp
/// design's `Svf::cutoff_range` at the sample rate, and the resonance to its `Svf::MIN_Q` up to
/// `Svf::MAX_Q`, where the filter reads them; a cell keeps what was written. What a control input
/// adds is clamped by the filter to the dsp's own ranges: the resonance to the same one, the cutoff
/// to `Svf::cutoff_range`, whose lower edge is 1 Hz, so an input may take the cutoff below the 20 Hz
/// that bounds the cell.
#[derive(Clone, Debug, Controls)]
pub struct SvfControls {
    /// The cutoff or centre frequency. A control input moves it in octaves, frame by frame.
    pub cutoff: Param<Hz>,
    /// The quality factor. A control input moves it linearly, frame by frame.
    pub resonance: Param<Q>,
    /// What the filter passes. No control input moves it. A write is taken at the next grid point
    /// and the filter ramps to the coefficients of the new response in [`GRID`]
    /// frames, with the state it has: every response is the same state-variable section.
    pub response: Param<Response>,
}

/// A state-variable filter over tutti-dsp-section's `ModulatedSvf`, of a response and a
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
/// The response is a setting with no control input, since an offset to a choice means nothing.
/// The signal has a port of its input and one of its output, not an in-place port, because the
/// dsp filter reads one block and writes another and has no in-place form. A control input left
/// unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The filter is aimed at the cells and the response at every frame that is a multiple of
/// [`GRID`] (counted from frame 0 of the graph's outputs, so the output does not depend
/// on where the blocks were cut), and ramps there in [`GRID`] frames. A block that
/// starts between two points begins with a stretch that keeps the aim of the block before. The
/// design is made again only when a value it is made from moved.
///
/// A control input is added to its control's ramped value by the dsp filter
/// ([`Control::modulation`](tutti_nodes_control::Control::modulation), the dsp's
/// `ModulatedSvfSignals`) and is never ramped itself. The inputs are read every
/// [`ModulatedSvf::STRIDE`](tutti_dsp_section::ModulatedSvf::STRIDE) (8) frames, at the frames of
/// the graph's outputs that are a multiple of it: the offsets of that frame apply up to the next
/// one, and the frames between are not read. A frame that is not finite moves nothing.
///
/// # Latency, tail and idle
///
/// The latency is the dsp filter's (none). With the signal and both control inputs silent the node
/// reports idle when the filter's tail to 120 dB down (`ModulatedSvf::tail`) has run, clearing the
/// filter's state in that call, so that the calls the renderer then skips and calls that would have
/// filtered silence give the same bits, or when every state is exactly 0
/// (`ModulatedSvf::is_at_rest`), clearing nothing, whichever comes first. The filter states no tail
/// while it ramps or after a call with an offset on an input. The node stays idle through the silent
/// calls that follow. A write to a cell wakes a skipped node (`Processor::wakes`), which moves the
/// filter's count of frames on by the frames skipped (`ModulatedSvf::advance`) before it reads the
/// cell, so the frames the inputs are read at stay those of the graph, and from that call on it
/// plays as a node called all along does. A node first called past frame 0 of the graph's outputs
/// counts the frames before it the same way, and takes its cells at once.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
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
/// let (declaration, _processor) = prepare_alone(&mut filter, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Svf<F> {
    map: ChannelMap,
    response: Param<Response>,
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
            response: Param::new(response),
        };
        let node = Self {
            map,
            response: controls.response.clone(),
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
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let cutoff = Control::declare(
            &mut ports,
            self.cutoff.clone(),
            Offset::Octaves,
            cutoff_range(rate),
        );
        let resonance = Control::declare(
            &mut ports,
            self.resonance.clone(),
            Offset::Linear,
            Design::<F>::MIN_Q..=Design::<F>::MAX_Q,
        );
        let out = ports.audio_output(self.map);
        let aim = SvfAim {
            response: ports.setting(self.response.clone()),
            cutoff,
            resonance,
            rate,
        };
        let runner = Runner::new(aim, rate, self.map.channels(), signal, out);
        ports.set_latency(runner.latency());
        Ok(ports.finish(runner))
    }
}

struct SvfAim {
    response: Setting<Response>,
    cutoff: Control<Hz>,
    resonance: Control<Q>,
    rate: SampleRate,
}

/// The dsp filter and the two controls whose inputs it reads frame by frame.
struct SvfEngine<F: Float> {
    filter: ModulatedSvf<F>,
    cutoff: Control<Hz>,
    resonance: Control<Q>,
}

impl<F: Float> Engine<F> for SvfEngine<F> {
    type Design = DspControls;

    fn retarget(&mut self, design: &DspControls) {
        self.filter.retarget(*design);
    }

    fn jump_to_target(&mut self) {
        self.filter.jump_to_target();
    }

    fn reset(&mut self) {
        self.filter.reset();
    }

    fn tail(&self) -> Tail {
        self.filter.tail(Idle::FLOOR)
    }

    fn is_at_rest(&self) -> bool {
        self.filter.is_at_rest()
    }

    fn latency(&self) -> Latency {
        self.filter.latency()
    }

    fn advance(&mut self, frames: Samples) {
        self.filter.advance(frames);
    }

    fn process(
        &mut self,
        inputs: &AudioInputs<'_, '_, F>,
        frames: Range<usize>,
        block: &mut Block<'_, F>,
    ) -> Result<(), BlockMismatch> {
        let signals = ModulatedSvfSignals {
            cutoff: self.cutoff.modulation(inputs, frames.clone()),
            q: self.resonance.modulation(inputs, frames),
        };
        self.filter.process(signals, block)
    }
}

impl<F: Float> Aim<F, 3> for SvfAim {
    type Design = DspControls;
    type Engine = SvfEngine<F>;

    fn engine(&self, initial: &DspControls, width: ChannelCount) -> SvfEngine<F> {
        SvfEngine {
            filter: ModulatedSvf::new(width, *initial, self.rate, Samples::new(GRID)),
            cutoff: self.cutoff.clone(),
            resonance: self.resonance.clone(),
        }
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.cutoff.is_silent(inputs) && self.resonance.is_silent(inputs)
    }

    fn values_at(&self, _inputs: &AudioInputs<'_, '_, F>, _frame: usize) -> [f64; 3] {
        // The engine adds the control inputs itself, frame by frame.
        <Self as Aim<F, 3>>::values(self)
    }

    fn values(&self) -> [f64; 3] {
        [
            self.cutoff.value(),
            self.resonance.value(),
            self.response.step(),
        ]
    }

    fn design(&self, values: [f64; 3], _rate: SampleRate) -> DspControls {
        DspControls {
            // The step is a whole number below the count, which `from_step` reads exactly.
            shape: shape(Response::from_step(values[2] as u32)),
            cutoff: Hz::new(values[0]),
            q: Q::clamped(values[1]),
        }
    }
}
