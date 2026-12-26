//! The comb filter node.

use crate::design::GRID;
use crate::runner::{Aim, Engine, Runner};
use core::marker::PhantomData;
use core::num::NonZeroUsize;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelCount, ChannelMap, Float};
use tutti_dsp_delay_line::Comb as Dsp;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_section::OnePole;
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param};
use tutti_units::{Bipolar, Latency, Normalized, SampleRate, Samples, Tail};

pub use tutti_dsp_delay_line::CombForm;

/// The cells an app writes to move a [`Comb`]; clones share the cells.
///
/// The gain is clamped to the range of the comb's form (`CombForm::clamp`): -1 up to 1 for a
/// feedforward comb, 0 up to 0.99 for a feedback comb. The damping is clamped to 0 up to 1, and the
/// loop's pole stops at 0.99, as the gain does: a damping past that is the darkest loop. Both are
/// clamped where the filter reads them, after the control input has moved them; a cell keeps what
/// was written.
#[derive(Clone, Debug, Controls)]
pub struct CombControls {
    /// The coefficient of the delayed signal. A control input moves it linearly.
    pub gain: Param<Bipolar>,
    /// How much each trip round a feedback comb's loop loses of its highs: 0 passes everything
    /// and the loop's low-pass narrows as it nears 1 (`s[n] = (1 - d) y[n] + d s[n - 1]`). A
    /// control input moves it linearly. A feedforward comb has no loop and no damping control
    /// (`None`).
    pub damping: Option<Param<Normalized>>,
}

/// A comb filter over tutti-dsp-delay-line's `Comb`, of a form, a delay in frames and a width
/// chosen when it is built.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the gain control input, mono, an offset added to the gain;
/// 3. for a feedback comb, audio input 2: the damping control input, mono, an offset added to the
///    damping;
/// 4. audio output 0: the filtered signal, of the signal's map.
///
/// A control input left unwired reads silence, which moves nothing.
///
/// # Response
///
/// A [`Feedforward`](CombForm::Feedforward) comb is `y[n] = x[n] + g x[n - D]` for a delay of `D`
/// frames: an impulse answers at frame 0 and again at frame `D` with the gain `g`. A
/// [`Feedback`](CombForm::Feedback) comb is `H(z) = z^-D / (1 - g z^-D)`: an impulse answers at
/// frames `D`, `2 D`, `3 D` with `g`, `g^2`, `g^3` of it and nothing before `D`. The delay is the
/// effect and not latency, so the node reports none.
///
/// # Controls
///
/// The comb is aimed at every frame that is a multiple of [`GRID`] (counted from frame
/// 0 of the graph's outputs, so the output does not depend on where the blocks were cut), at the
/// value each control has at that frame, and the dsp ramps the gain to it in [`GRID`]
/// frames; the damping takes effect at once. A control input that is NaN or infinite at that frame
/// moves nothing. The design is made again only when a value moved.
///
/// # Latency, tail and idle
///
/// The latency is none. With the signal and the control inputs silent the node reports idle when the
/// comb's tail to 120 dB down (`Comb::tail` at `Idle::FLOOR`: `D` frames for a feedforward comb, the
/// trips of the gain to the floor for a feedback comb, finite at every gain and damping) has run,
/// clearing the delay line in that call, or when the line is exactly at rest (`Comb::is_at_rest`),
/// clearing nothing, whichever comes first.
/// A write to a cell wakes a skipped node (`Processor::wakes`), so from that call on it plays as a
/// node called all along does.
///
/// # Example
///
/// ```
/// use core::num::NonZeroUsize;
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_filter::{Comb, CombForm};
/// use tutti_units::Bipolar;
///
/// let (mut comb, controls) = Comb::<f32>::new(
///     ChannelMap::STEREO,
///     CombForm::Feedback,
///     NonZeroUsize::new(480).unwrap(),
///     Bipolar::new(0.5).unwrap(),
/// );
/// controls.gain.store(Bipolar::new(0.25).unwrap());
/// let (declaration, _processor) = prepare_alone(&mut comb, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 3);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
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
    /// A comb of `form` over `map` with a delay of `delay` frames and the coefficient `gain`, and
    /// the cells that move it. The damping of a feedback comb starts at 0.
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
            Offset::Linear,
            self.form.clamp(Bipolar::MIN)..=self.form.clamp(Bipolar::MAX),
        );
        let damping = self.cells.damping.as_ref().map(|cell| {
            Control::declare(
                &mut ports,
                cell.clone(),
                Offset::Linear,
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
