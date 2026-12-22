//! The state-variable filter node.

use crate::design::{Response, cutoff_range, design};
use crate::runner::{Aim, Runner, section_engine};
use core::marker::PhantomData;
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_section::{Filter, Svf as Design, SvfCoefficients};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareError, Processor, RenderConfig};
use tutti_nodes_control::{Control, Setting};
use tutti_param::{Param, Stepped};
use tutti_units::{Hz, Q, SampleRate};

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
    /// What the filter passes. No control input moves it. A write is taken at the next grid point
    /// and the filter ramps to the coefficients of the new response in [`GRID`](crate::GRID)
    /// frames, with the state it has: every response is the same state-variable section.
    pub response: Param<Response>,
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
/// The response is a setting with no control input, since an offset to a choice means nothing.
/// The signal has a port of its input and one of its output, not an in-place port, because the
/// dsp `Filter` reads one block and writes another and has no in-place form. A control input left
/// unwired reads silence, which moves nothing.
///
/// # Controls
///
/// The filter is aimed at every frame that is a multiple of [`GRID`](crate::GRID) (counted from frame 0 of the
/// graph's outputs, so the output does not depend on where the blocks were cut), at the value each
/// control has at that frame, and the dsp `Filter` ramps to it in [`GRID`](crate::GRID) frames. A block that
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
/// have filtered silence give the same bits. The node stays idle through the silent calls that
/// follow whatever the cells do meanwhile. The first call after a skip takes the filter to the
/// design of the cells' values at once, as the calls it missed would have let it finish, and
/// ramps from there to what the control inputs read.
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
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = config.sample_rate();
        let mut ports = Declaration::new();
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
            response: Setting::new(self.response.clone()),
            cutoff,
            resonance,
        };
        let runner = Runner::new(aim, rate, self.map.channels(), signal, out);
        ports.set_latency(runner.latency());
        Ok((ports, Box::new(runner)))
    }
}

struct SvfAim {
    response: Setting<Response>,
    cutoff: Control<Hz>,
    resonance: Control<Q>,
}

impl<F: Float> Aim<F, 3> for SvfAim {
    type Design = SvfCoefficients<F>;
    type Engine = Filter<SvfCoefficients<F>>;

    fn engine(&self, initial: SvfCoefficients<F>, width: ChannelCount) -> Self::Engine {
        section_engine(initial, width)
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.cutoff.is_silent(inputs) && self.resonance.is_silent(inputs)
    }

    fn at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 3] {
        [
            self.cutoff.at(inputs, frame),
            self.resonance.at(inputs, frame),
            self.response.step(),
        ]
    }

    fn values(&self) -> [f64; 3] {
        [
            self.cutoff.value(),
            self.resonance.value(),
            self.response.step(),
        ]
    }

    fn design(&self, values: [f64; 3], rate: SampleRate) -> SvfCoefficients<F> {
        // The step is a whole number below the count, which `from_step` reads exactly.
        design(
            Response::from_step(values[2] as u32),
            values[0],
            values[1],
            rate,
        )
    }
}
