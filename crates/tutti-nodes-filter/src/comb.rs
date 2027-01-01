//! The comb filter node.

use crate::design::GRID;
use core::marker::PhantomData;
use core::num::NonZeroUsize;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_delay_line::Comb as Dsp;
use tutti_dsp_section::OnePole;
use tutti_graph_node::{PrepareError, RenderConfig};
use tutti_nodes_effect::{AudioEffect, AudioEffectNode, BlockPart, EffectControls};
use tutti_param::{Controls, Param};
use tutti_units::{Bipolar, Normalized, Samples};

pub use tutti_dsp_delay_line::CombForm;

/// The knobs of a [`Comb`]: its gain and, for a feedback comb, its damping.
///
/// Clones are the same knobs, so any thread can have one.
///
/// The node limits the gain to -1 up to 1 for a feedforward comb, and 0 up to 0.99 for a feedback
/// one, so that echoes die away. The damping is limited to 0 up to 1; past 0.99 it sounds the same.
/// Both are limited after the control input has moved them.
#[derive(Clone, Debug, Controls, EffectControls)]
pub struct CombControls {
    /// How loud the delayed copy is. A control input adds to it.
    #[control(Linear, Bipolar::MIN..=Bipolar::MAX)]
    pub gain: Param<Bipolar>,
    /// How much of the highs each pass round a feedback comb loses: 0 none, up to 1.
    ///
    /// A control input adds to it. `None` for a feedforward comb, which has no loop.
    #[control(Linear, Normalized::MIN..=Normalized::MAX)]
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
/// A value written while the node plays is heard from a point of the 16-frame grid, counted from
/// the graph's first frame: in a block that begins between two points, from the next of them and
/// not from the block's start.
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
#[derive(Debug, AudioEffectNode)]
pub struct Comb<F> {
    map: ChannelMap,
    form: CombForm,
    delay: NonZeroUsize,
    controls: CombControls,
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
            controls: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// The sound of a [`Comb`].
#[doc(hidden)]
#[derive(Debug)]
pub struct CombEffect {
    form: CombForm,
}

impl<F: Float> AudioEffect<F> for CombEffect {
    type Controls = CombControls;
    type State = Dsp<F>;

    fn set_controls(&mut self, comb: &mut Dsp<F>, values: &CombControlsValues) {
        comb.retarget(self.form.clamp(values.gain));
        // The loop's low-pass covers the fraction `1 - d` of the distance to its input.
        let damping = values.damping.map_or(0.0, |damping| damping.get());
        comb.retarget_damping(OnePole::from_coefficient(1.0 - damping));
    }

    fn process(&mut self, comb: &mut Dsp<F>, part: BlockPart<'_, '_, '_, F, CombControls>) {
        part.run(|block, _| comb.process(block));
    }
}

impl<F: Float> AudioEffectNode<F> for Comb<F> {
    type Effect = CombEffect;

    fn controls(&self) -> CombControls {
        self.controls.clone()
    }

    fn input_channels(&self) -> ChannelMap {
        self.map
    }

    fn new_effect(
        &self,
        _: &RenderConfig,
        _: ChannelMap,
    ) -> Result<(CombEffect, Dsp<F>), PrepareError> {
        let gain = self.form.clamp(self.controls.gain.load());
        let comb = Dsp::new(
            self.map.channels(),
            self.form,
            self.delay,
            gain,
            Samples::new(GRID),
        );
        Ok((CombEffect { form: self.form }, comb))
    }
}
