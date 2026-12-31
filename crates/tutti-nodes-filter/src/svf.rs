//! The state-variable filter node.

use crate::design::{GRID, Response, cutoff_range, shape};
use crate::runner::{Aim, Engine, Runner};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelCount, ChannelMap, Float};
use tutti_dsp_section::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_section::{
    ModulatedSvf, ModulatedSvfSignals, Svf as Design, SvfControls as DspControls,
};
use tutti_graph_controls::{Choice, Control, LinearLaw, OctaveLaw, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param, Stepped};
use tutti_units::{Hz, Latency, Q, SampleRate, Samples, Tail};

/// The knobs of a [`Svf`]: its cutoff, resonance and response.
///
/// Clones are the same knobs, so any thread can have one.
///
/// The node limits the cutoff to [`MIN_CUTOFF`](crate::MIN_CUTOFF) up to 0.499 of the sample rate,
/// and the resonance to 0.01 up to 1000, when it reads them; a knob keeps what you wrote. A control
/// input is limited to the same ranges, except that it may take the cutoff down to 1 Hz.
#[derive(Clone, Debug, Controls)]
pub struct SvfControls {
    /// The cutoff, or the centre of a band. A control input moves it in octaves.
    pub cutoff: Param<Hz>,
    /// The quality factor, `Q`. A control input adds to it.
    pub resonance: Param<Q>,
    /// What the filter keeps. No control input moves it.
    ///
    /// A change glides over 16 frames, and the filter keeps its state.
    pub response: Param<Response>,
}

/// A clean filter for sweeping: low-pass, high-pass, band-pass, notch or all-pass.
///
/// It is a *state-variable* filter of 12 dB an octave, the one to try first. It stays well behaved
/// while its cutoff moves fast. For an analog character use [`Ladder`](crate::Ladder), and for a
/// steeper cut [`Cut`](crate::Cut). It runs `tutti_dsp_section::ModulatedSvf`.
///
/// # Choosing the settings
///
/// The [`Response`] is what it keeps. `Q::BUTTERWORTH` (about 0.707) is a flat low-pass with no
/// peak at the cutoff. A higher `Q` adds a peak there.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the cutoff control input, mono: octaves to add |
/// | audio input 2 | the resonance control input, mono: what to add to `Q` |
/// | audio output 0 | the filtered signal, with the signal's channels |
///
/// # Latency, tail and idle
///
/// There is no latency. With all inputs silent it rests once it has rung out to 120 dB down, or
/// once every value inside it is exactly 0. Writing a knob wakes it.
///
/// # Changing the controls
///
/// Knobs are read every [`GRID`] frames (16), and the filter glides there over 16
/// frames. The control inputs are read every 8 frames, counted from frame 0 of the graph's
/// outputs: the value of that frame applies up to the next one. They are added to the gliding
/// value, so they can sweep fast.
///
/// # Examples
///
/// A constant signal is at 0 Hz, so a low-pass keeps it and a high-pass removes it:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_filter::{Response, Svf};
/// use tutti_units::{Hz, Q};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// for (response, kept) in [(Response::LowPass, 1.0), (Response::HighPass, 0.0)] {
///     let (mut filter, _controls) =
///         Svf::<f32>::new(ChannelMap::MONO, response, Hz::new(1_000.0), Q::BUTTERWORTH);
///
///     let mut rig = NodeRig::prepare(&mut filter, RenderConfig::default())?;
///     let [signal, _cutoff, _resonance] = rig.declaration().audio_inputs().indices()?;
///     let [out] = rig.declaration().audio_outputs().indices()?;
///     rig.audio_input_mut(signal).plane_mut(0).fill(1.0);
///     # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
///     rig.run(Samples::new(512), start)?;
///     assert!((rig.audio_output(out).plane(0)[511] - kept).abs() < 1e-4);
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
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
    /// Creates a filter for the channels of `map`, and the knobs that move it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_filter::{Response, Svf};
    /// use tutti_units::{Hz, Q};
    ///
    /// let (_node, controls) = Svf::<f32>::new(
    ///     ChannelMap::STEREO,
    ///     Response::LowPass,
    ///     Hz::new(1_000.0),
    ///     Q::BUTTERWORTH,
    /// );
    /// controls.cutoff.store(Hz::new(2_000.0));
    /// controls.response.store(Response::Notch);
    /// assert_eq!(controls.response.load(), Response::Notch);
    /// ```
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
            OctaveLaw,
            cutoff_range(rate),
        );
        let resonance = Control::declare(
            &mut ports,
            self.resonance.clone(),
            LinearLaw,
            Design::<F>::MIN_Q..=Design::<F>::MAX_Q,
        );
        let out = ports.audio_output(self.map);
        let aim = SvfAim {
            response: ports.choice(self.response.clone()),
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
    response: Choice<Response>,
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

    fn is_ramping(&self) -> bool {
        StatefulProcessor::is_ramping(&self.filter)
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
