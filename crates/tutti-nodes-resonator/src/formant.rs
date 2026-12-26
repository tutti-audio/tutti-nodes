//! The formant filter.

use crate::runner::{Resonator, Runner};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_synthesis as dsp;
use tutti_dsp_synthesis::{FormantControls, Formants};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports, Setting};
use tutti_nodes_idle::Idle;
use tutti_param::{Controls, Param, Stepped};
use tutti_units::{Mix, Samples, Tail};

/// The kind of voice whose vowel table a [`FormantFilter`] plays.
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

/// A vowel of the table.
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

/// The cells an app writes to move a [`FormantFilter`]; clones share the cells.
#[derive(Clone, Debug, Controls)]
pub struct FormantFilterControls {
    /// Whose vowel table.
    pub voice: Param<Voice>,
    /// The vowel at a mix of 0.
    pub vowel: Param<Vowel>,
    /// The vowel at a mix of 1.
    pub toward: Param<Vowel>,
    /// How far from `vowel` to `toward`: every formant moves along a straight line. A control input
    /// adds to it.
    pub mix: Param<Mix>,
}

/// Five parallel band-passes at a voice's vowel formants, over tutti-dsp-synthesis'
/// `FormantFilter` and the Csound manual's table.
///
/// # Ports
///
/// 1. audio input 0: the source, of the [`ChannelMap`] given to [`new`](Self::new), each channel
///    through its own filter;
/// 2. audio input 1: the control input of the mix, mono;
/// 3. audio output 0: the sum of the formants, of the source's map.
///
/// The cells are read on the [`GRID`](crate::GRID) and the filter ramps to them over 5 ms; the
/// control input is read every 8 frames.
///
/// # Latency, tail and idle
///
/// The latency is none. The node reports idle once its inputs are silent and either the filter is
/// exactly at rest or its ring-out to [`Idle::FLOOR`](tutti_nodes_idle::Idle::FLOOR) has passed,
/// which it clears the state after. A NaN or an infinity in the input is passed on and the state is
/// reset after it.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_resonator::{FormantFilter, Voice, Vowel};
/// use tutti_units::Mix;
///
/// let (mut choir, controls) =
///     FormantFilter::<f32>::new(ChannelMap::STEREO, Voice::Alto, Vowel::A);
/// controls.toward.store(Vowel::O);
/// controls.mix.store(Mix::clamped(0.5));
/// let (declaration, _processor) = prepare_alone(&mut choir, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct FormantFilter<F> {
    map: ChannelMap,
    cells: FormantFilterControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> FormantFilter<F> {
    /// A filter at `voice`'s `vowel` over `map`, and the cells that move it: `toward` is the same
    /// vowel and the mix 0.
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
        let voice = ports.setting(self.cells.voice.clone());
        let vowel = ports.setting(self.cells.vowel.clone());
        let toward = ports.setting(self.cells.toward.clone());
        let mix = Control::declare(
            &mut ports,
            self.cells.mix.clone(),
            Offset::Linear,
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
    voice: Setting<Voice>,
    vowel: Setting<Vowel>,
    toward: Setting<Vowel>,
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

    fn reset(&mut self) {
        self.filter.reset();
    }
}
