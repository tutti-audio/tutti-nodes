//! The formant filter.

use crate::runner::{Resonator, Runner};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_synthesis as dsp;
use tutti_dsp_synthesis::tutti_dsp_processor::StatefulProcessor;
use tutti_dsp_synthesis::{FormantControls, Formants};
use tutti_graph_controls::{Choice, Control, DesignedValues, LinearLaw, Ports};
use tutti_graph_idle::Idle;
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param, Stepped};
use tutti_units::{Mix, Samples, Tail};

/// The kind of singer whose vowels a [`FormantFilter`] plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Stepped)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Voice {
    /// A bass voice.
    Bass,
    /// A tenor voice.
    Tenor,
    /// A countertenor voice.
    Countertenor,
    /// An alto voice.
    Alto,
    /// A soprano voice.
    Soprano,
}

/// A sung vowel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Stepped)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Vowel {
    /// The vowel of "father".
    A,
    /// The vowel of "bet".
    E,
    /// The vowel of "beet".
    I,
    /// The vowel of "boat".
    O,
    /// The vowel of "boot".
    U,
}

const fn dsp_voice(voice: Voice) -> dsp::Voice {
    match voice {
        Voice::Bass => dsp::Voice::Bass,
        Voice::Tenor => dsp::Voice::Tenor,
        Voice::Countertenor => dsp::Voice::Countertenor,
        Voice::Alto => dsp::Voice::Alto,
        Voice::Soprano => dsp::Voice::Soprano,
    }
}

const fn dsp_vowel(vowel: Vowel) -> dsp::Vowel {
    match vowel {
        Vowel::A => dsp::Vowel::A,
        Vowel::E => dsp::Vowel::E,
        Vowel::I => dsp::Vowel::I,
        Vowel::O => dsp::Vowel::O,
        Vowel::U => dsp::Vowel::U,
    }
}

/// The knobs of a [`FormantFilter`].
///
/// Clones are the same knobs, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct FormantFilterControls {
    /// Whose vowels are used.
    pub voice: Param<Voice>,
    /// The vowel heard at a mix of 0.
    pub vowel: Param<Vowel>,
    /// The vowel heard at a mix of 1.
    pub toward: Param<Vowel>,
    /// How far to go from `vowel` to `toward`, from 0 to 1. A control input adds to it.
    ///
    /// Each formant moves in a straight line, so you can glide between vowels.
    pub mix: Param<Mix>,
}

/// A filter that gives a sound the colour of a sung vowel.
///
/// A mouth and throat boost certain bands of frequencies, called *formants*, and where they lie is
/// what tells "ah" from "ee". This node boosts five of them, for a [`Voice`] and a [`Vowel`], with
/// values from the table in the Csound manual. The five filtered copies are added together. Each
/// channel is filtered on its own.
///
/// It works best on a source rich in harmonics, such as a saw wave or noise.
///
/// # Examples
///
/// A 600 Hz tone is near the first formant of a bass "ah" and far from those of "ee":
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_resonator::{FormantFilter, Voice, Vowel};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// // The loudest sample of the tone after the filter.
/// let through = |vowel: Vowel| -> Result<f32, Box<dyn std::error::Error>> {
///     let (mut mouth, _knobs) = FormantFilter::<f32>::new(ChannelMap::MONO, Voice::Bass, vowel);
///     let mut rig = NodeRig::prepare(&mut mouth, RenderConfig::default())?;
///     let [source, _mix] = rig.declaration().audio_inputs().indices()?;
///     let [out] = rig.declaration().audio_outputs().indices()?;
///     let mut peak = 0.0f32;
///     for block in 0..10 {
///         // 80 samples a cycle is 600 Hz at 48 kHz.
///         for (i, x) in rig.audio_input_mut(source).plane_mut(0).iter_mut().enumerate() {
///             *x = (std::f32::consts::TAU * ((block * 512 + i) % 80) as f32 / 80.0).sin();
///         }
/// #         let start =
/// #             OutputFrame::new(Frame::new((block * 512) as u64), Alignment::ZERO, Arrival::ZERO);
///         rig.run(Samples::new(512), start)?;
///         peak = rig.audio_output(out).plane(0).iter().fold(0.0, |p, x| p.max(x.abs()));
///     }
///     Ok(peak)
/// };
///
/// assert!(through(Vowel::A)? > 0.8);
/// assert!(through(Vowel::I)? < 0.3);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the source, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the mix control input, mono: added to the mix |
/// | audio output 0 | the result, with the source's channels |
///
/// The knobs are read every [`GRID`](crate::GRID) samples and glided to over 5 ms. The control
/// input is read every 8 samples.
///
/// # Latency, tail and idle
///
/// There is no latency. The node rests once its inputs are silent and it has rung down to silence.
#[derive(Debug)]
pub struct FormantFilter<F> {
    map: ChannelMap,
    cells: FormantFilterControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> FormantFilter<F> {
    /// Creates a filter at `vowel` of `voice`, and the knobs that move it.
    ///
    /// The vowel to move toward starts as the same one, and the mix at 0. See [`FormantFilter`] for
    /// an example.
    #[must_use]
    pub fn new(map: ChannelMap, voice: Voice, vowel: Vowel) -> (Self, FormantFilterControls) {
        let controls = FormantFilterControls {
            voice: Param::new(voice),
            vowel: Param::new(vowel),
            toward: Param::new(vowel),
            mix: Param::new(Mix::MIN),
        };
        let node = Self {
            map,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for FormantFilter<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let voice = ports.choice(self.cells.voice.clone());
        let vowel = ports.choice(self.cells.vowel.clone());
        let toward = ports.choice(self.cells.toward.clone());
        let mix = Control::declare(
            &mut ports,
            self.cells.mix.clone(),
            LinearLaw,
            Mix::MIN..=Mix::MAX,
        );
        let out = ports.audio_output(self.map);
        let cells = Cells {
            voice,
            vowel,
            toward,
            mix,
        };
        let filter = dsp::FormantFilter::new(
            &cells.design().formants,
            self.map.channels(),
            cx.config().sample_rate(),
        );
        let designed = DesignedValues::new(cells.values());
        let mut tract = Tract {
            filter,
            cells,
            designed,
        };
        tract.filter.retarget(&tract.cells.design());
        tract.filter.jump_to_target();
        Ok(ports.finish(Runner::new(tract, signal, out)))
    }
}

struct Cells {
    voice: Choice<Voice>,
    vowel: Choice<Vowel>,
    toward: Choice<Vowel>,
    mix: Control<Mix>,
}

impl Cells {
    fn values(&self) -> [f64; 4] {
        [
            self.voice.step(),
            self.vowel.step(),
            self.toward.step(),
            self.mix.value(),
        ]
    }

    fn design(&self) -> FormantControls {
        let voice = dsp_voice(self.voice.value());
        FormantControls {
            formants: Formants::csound(voice, dsp_vowel(self.vowel.value())),
            toward: Formants::csound(voice, dsp_vowel(self.toward.value())),
            mix: Mix::clamped(self.mix.value()),
        }
    }
}

struct Tract<F: Float> {
    filter: dsp::FormantFilter<F>,
    cells: Cells,
    designed: DesignedValues<4>,
}

impl<F: Float> Resonator<F> for Tract<F> {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.cells.mix.is_silent(inputs)
    }

    fn aim(&mut self, _at: Option<(&AudioInputs<'_, '_, F>, usize)>) {
        // The cells alone: the dsp adds the control input to the mix.
        if self.designed.update(self.cells.values()) {
            self.filter.retarget(&self.cells.design());
        }
    }

    fn advance(&mut self, frames: Samples) {
        self.filter.advance(frames);
    }

    fn process(
        &mut self,
        inputs: &AudioInputs<'_, '_, F>,
        range: Range<usize>,
        block: &mut Block<'_, F>,
    ) -> Result<(), BlockMismatch> {
        self.filter
            .process_modulated(self.cells.mix.modulation(inputs, range), block)
    }

    fn tail(&self) -> Tail {
        self.filter.tail(Idle::FLOOR)
    }

    fn is_at_rest(&self) -> bool {
        self.filter.is_at_rest()
    }

    fn is_ramping(&self) -> bool {
        StatefulProcessor::is_ramping(&self.filter)
    }

    fn reset(&mut self) {
        self.filter.reset();
    }
}
