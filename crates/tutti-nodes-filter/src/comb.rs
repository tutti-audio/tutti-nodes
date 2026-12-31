//! The comb filter node.

use crate::design::GRID;
use crate::runner::{Aim, Engine, Runner};
use core::marker::PhantomData;
use core::num::NonZeroUsize;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelCount, ChannelMap, Float};
use tutti_dsp_delay_line::Comb as Dsp;
use tutti_dsp_delay_line::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_section::OnePole;
use tutti_graph_controls::{Control, LinearLaw, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Bipolar, Latency, Normalized, SampleRate, Samples, Tail};

pub use tutti_dsp_delay_line::CombForm;

/// The knobs of a [`Comb`]: its gain and, for a feedback comb, its damping.
///
/// Clones are the same knobs, so any thread can have one.
///
/// The node limits the gain to -1 up to 1 for a feedforward comb, and 0 up to 0.99 for a feedback
/// one, so that echoes die away. The damping is limited to 0 up to 1; past 0.99 it sounds the same.
/// Both are limited after the control input has moved them.
#[derive(Clone, Debug, Controls)]
pub struct CombControls {
    /// How loud the delayed copy is. A control input adds to it.
    pub gain: Param<Bipolar>,
    /// How much of the highs each pass round a feedback comb loses: 0 none, up to 1.
    ///
    /// A control input adds to it. `None` for a feedforward comb, which has no loop.
    pub damping: Option<Param<Normalized>>,
}

/// Adds a short, delayed copy of a signal to itself, which gives a hollow or metallic tone.
///
/// A delay of a few milliseconds makes a row of evenly spaced peaks and dips in the spectrum, the
/// teeth of the *comb*. It runs `tutti-dsp-delay-line`'s `Comb`. For echoes you hear one by one,
/// use `tutti-nodes-delay`.
///
/// # The two forms
///
/// The [`CombForm`] is fixed when the node is built:
///
/// - [`Feedforward`](CombForm::Feedforward): the input plus one copy, `D` frames later, times the
///   gain: `y[n] = x[n] + g x[n - D]`.
/// - [`Feedback`](CombForm::Feedback): only echoes, at `D`, `2 D`, `3 D` frames and so on, each
///   `g` times the one before: `H(z) = z^-D / (1 - g z^-D)`.
///
/// The delay is the effect, so the node reports no latency for it.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the gain control input, mono: what to add to the gain |
/// | audio input 2 | the damping control input, mono (a feedback comb only) |
/// | audio output 0 | the result, with the signal's channels |
///
/// # Latency, tail and idle
///
/// There is no latency. A feedforward comb rings on for `D` frames. A feedback comb rings for as
/// many echoes as the gain takes to fall 120 dB, a finite time at every setting. With its inputs
/// silent the node rests after that, or once its delay line is exactly 0.
///
/// # Changing the controls
///
/// Knobs and control inputs are read every [`GRID`] frames (16). The gain glides there
/// over 16 frames; the damping takes effect at once.
///
/// # Examples
///
/// One click in a feedback comb with a delay of 100 samples:
///
/// ```
/// use core::num::NonZeroUsize;
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_filter::{Comb, CombForm};
/// use tutti_units::Bipolar;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let delay = NonZeroUsize::new(100).unwrap();
/// let half = Bipolar::new(0.5).unwrap();
/// let (mut comb, _controls) =
///     Comb::<f32>::new(ChannelMap::MONO, CombForm::Feedback, delay, half);
///
/// let mut rig = NodeRig::prepare(&mut comb, RenderConfig::default())?;
/// let [signal, ..] = rig.declaration().audio_inputs().indices::<3>()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0)[0] = 1.0;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(256), start)?;
///
/// let heard = rig.audio_output(out);
/// assert_eq!(heard.plane(0)[0], 0.0); // only echoes
/// assert_eq!(heard.plane(0)[100], 1.0);
/// assert_eq!(heard.plane(0)[200], 0.5);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Comb<F> {
    map: ChannelMap,
    form: CombForm,
    delay: NonZeroUsize,
    cells: CombControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Comb<F> {
    /// Creates a comb of `form` with a delay of `delay` frames and the gain `gain`, and its knobs.
    ///
    /// The damping of a feedback comb starts at 0. The delay is fixed; the node allocates that many
    /// frames for each channel of `map`.
    ///
    /// # Examples
    ///
    /// A feedforward comb has no damping:
    ///
    /// ```
    /// use core::num::NonZeroUsize;
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_filter::{Comb, CombForm};
    /// use tutti_units::Bipolar;
    ///
    /// let delay = NonZeroUsize::new(48).unwrap(); // 1 ms at 48 kHz
    /// let (_node, controls) =
    ///     Comb::<f32>::new(ChannelMap::STEREO, CombForm::Feedforward, delay, Bipolar::MAX);
    /// assert!(controls.damping.is_none());
    /// ```
    #[must_use]
    pub fn new(
        map: ChannelMap,
        form: CombForm,
        delay: NonZeroUsize,
        gain: Bipolar,
    ) -> (Self, CombControls) {
        let controls = CombControls {
            gain: Param::new(gain),
            damping: matches!(form, CombForm::Feedback).then(|| Param::new(Normalized::MIN)),
        };
        let node = Self {
            map,
            form,
            delay,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Comb<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let gain = Control::declare(
            &mut ports,
            self.cells.gain.clone(),
            LinearLaw,
            self.form.clamp(Bipolar::MIN)..=self.form.clamp(Bipolar::MAX),
        );
        let damping = self.cells.damping.as_ref().map(|cell| {
            Control::declare(
                &mut ports,
                cell.clone(),
                LinearLaw,
                Normalized::MIN..=Normalized::MAX,
            )
        });
        let out = ports.audio_output(self.map);
        let aim = CombAim {
            form: self.form,
            delay: self.delay,
            gain,
            damping,
        };
        let runner = Runner::new(aim, rate, self.map.channels(), signal, out);
        ports.set_latency(runner.latency());
        Ok(ports.finish(runner))
    }
}

struct CombAim {
    form: CombForm,
    delay: NonZeroUsize,
    gain: Control<Bipolar>,
    damping: Option<Control<Normalized>>,
}

/// The gain and the damping a comb moves to.
#[derive(Clone, Copy)]
struct CombDesign<F> {
    gain: Bipolar,
    damping: OnePole<F>,
}

impl<F: Float> Aim<F, 2> for CombAim {
    type Design = CombDesign<F>;
    type Engine = CombEngine<F>;

    fn engine(&self, initial: &CombDesign<F>, width: ChannelCount) -> CombEngine<F> {
        let comb = Dsp::new(
            width,
            self.form,
            self.delay,
            initial.gain,
            Samples::new(GRID),
        );
        let mut engine = CombEngine { comb };
        engine.retarget(initial);
        engine.jump_to_target();
        engine
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.gain.is_silent(inputs)
            && self
                .damping
                .as_ref()
                .is_none_or(|damping| damping.is_silent(inputs))
    }

    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 2] {
        [
            self.gain.value_at(inputs, frame),
            self.damping
                .as_ref()
                .map_or(0.0, |damping| damping.value_at(inputs, frame)),
        ]
    }

    fn values(&self) -> [f64; 2] {
        [
            self.gain.value(),
            self.damping.as_ref().map_or(0.0, Control::value),
        ]
    }

    fn design(&self, values: [f64; 2], _rate: SampleRate) -> CombDesign<F> {
        CombDesign {
            gain: Bipolar::clamped(values[0]),
            // The loop's low-pass covers the fraction `1 - d` of the distance to its input.
            damping: OnePole::from_coefficient(1.0 - values[1]),
        }
    }
}

struct CombEngine<F: Float> {
    comb: Dsp<F>,
}

impl<F: Float> Engine<F> for CombEngine<F> {
    type Design = CombDesign<F>;

    fn retarget(&mut self, design: &CombDesign<F>) {
        self.comb.retarget(design.gain);
        self.comb.retarget_damping(design.damping);
    }

    fn jump_to_target(&mut self) {
        self.comb.jump_to_target();
    }

    fn is_ramping(&self) -> bool {
        StatefulProcessor::is_ramping(&self.comb)
    }

    fn reset(&mut self) {
        self.comb.reset();
    }

    fn tail(&self) -> Tail {
        self.comb.tail(Idle::FLOOR)
    }

    fn is_at_rest(&self) -> bool {
        self.comb.is_at_rest()
    }

    fn latency(&self) -> Latency {
        self.comb.latency()
    }

    fn advance(&mut self, frames: Samples) {
        self.comb.advance(frames);
    }

    fn process(
        &mut self,
        _inputs: &AudioInputs<'_, '_, F>,
        _frames: Range<usize>,
        block: &mut Block<'_, F>,
    ) -> Result<(), BlockMismatch> {
        self.comb.process(block)
    }
}
