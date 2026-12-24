//! The brass instrument.

use crate::runner::{Resonator, Runner, floor, in_place};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_waveguide as dsp;
use tutti_dsp_waveguide::{HighestPitch, LipDamping, LowestPitch, ReflectionPole};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports, Setting};
use tutti_nodes_idle::Idle;
use tutti_param::{Param, Stepped};
use tutti_units::{Cents, Hz, Samples, Tail, Unit};

/// Which partial of the bore's harmonic series the lips sound: 1, the bore's fundamental, to 8.
///
/// Eight is the highest harmonic of the dsp's pitch bound (see its `Brass`, "Pitch and
/// register"). [`new`](Self::new) refuses anything else and never clamps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Unit)]
#[unit(range(min = 1, max = 8))]
pub struct Harmonic(u8);

impl Default for Harmonic {
    /// The fourth harmonic.
    fn default() -> Self {
        Self(4)
    }
}

impl Stepped for Harmonic {
    const COUNT: u32 = (Harmonic::MAX.0 - Harmonic::MIN.0) as u32 + 1;

    fn to_step(self) -> u32 {
        u32::from(self.0 - Self::MIN.0)
    }

    fn from_step(index: u32) -> Self {
        // Under `COUNT`, so it fits in `u8`.
        Self(Self::MIN.0 + index.min(Self::COUNT - 1) as u8)
    }
}

/// The furthest [`BrassControls::lip_offset`] moves the lips either way, an octave.
const MAX_LIP_OFFSET: Cents = Cents::new(1_200.0);

/// The cells an app writes to move a [`Brass`]; clones share the cells.
#[derive(Clone, Debug)]
pub struct BrassControls {
    /// The note that sounds, clamped to the node's lowest up to its highest, and to at most an
    /// eighth of the sample rate. A control input adds octaves to it.
    pub pitch: Param<Hz>,
    /// Which partial of the bore's series that note is: the bore is as long as makes
    /// `pitch / harmonic` its fundamental.
    pub harmonic: Param<Harmonic>,
    /// How far the lips are bent from where they sound the note
    /// (`tutti_dsp_waveguide::BrassControls::lip_for`), up to 1200 cents either way. It is an
    /// interval of the lips' resonance, not of the note, which follows it by less, and further up
    /// than down. A control input adds cents to it.
    pub lip_offset: Param<Cents>,
    /// The damping of the lips. A control input adds to it.
    pub damping: Param<LipDamping>,
    /// The pole of the bell's reflection filter: the nearer -0.99 the darker. A control input adds
    /// to it.
    pub reflection: Param<ReflectionPole>,
}

/// A brass instrument, over tutti-dsp-waveguide's `Brass`: a lip reed on a bore, blown by the
/// pressure on its input.
///
/// # Ports
///
/// 1. audio input 0: the mouth pressure, mono;
/// 2. audio inputs 1 to 4: the control inputs of the pitch (octaves), the lip offset (cents), the
///    damping and the reflection pole, mono;
/// 3. audio output 0: what the bell radiates, mono.
///
/// The controls are read on the [`GRID`](crate::GRID), and take effect at once. The harmonic is a
/// choice, with no control input.
///
/// # Pitch
///
/// A player sets the note, [`pitch`](BrassControls::pitch), and which partial of the bore it is,
/// [`harmonic`](BrassControls::harmonic). The node gives the dsp a bore of `pitch / harmonic` and
/// lips of `lip_for(pitch)` moved by [`lip_offset`](BrassControls::lip_offset), which bends the
/// note: lips a little off it sound it sharp or flat, and far off it they lock to another harmonic.
/// The dsp's `Brass` states how near the note sounds: within 3.5 cents for a bore
/// (`pitch / harmonic`) from 55 to 466 Hz with the default damping, a bell pole from -0.8 to 0 and
/// a mouth pressure from 0.2 to 4.
///
/// # Range and oversampling
///
/// The node is built for the notes [`LowestPitch`] to [`HighestPitch`], and neither end has a
/// default. Its bore holds the eighth harmonic's of the lowest note (as far as 1 Hz), so no choice
/// of harmonic moves a note of the range. The dsp takes the smallest factor of 1, 2 or 4 that lets every note up to the highest
/// speak (its table is in the dsp's `Brass`). A highest above an eighth of the sample rate, the
/// highest the model plays, counts as that. [`with_oversampling`](Self::with_oversampling) sets the
/// factor whatever the range.
///
/// # Latency, tail and idle
///
/// The latency is the dsp's: that of the half-bands an oversampled bore comes down through, and
/// none at a factor of 1. The node reports idle once its inputs are silent and either the bore is
/// exactly at rest or its ring-out to [`Idle::FLOOR`](tutti_nodes_idle::Idle::FLOOR), and the
/// latency after it, have passed, which it clears the bore after. The dsp's figure holds against
/// any lips, so it is longer than the ring-out of most. Once the input has stopped, what it stores is
/// dropped as soon as it cannot reach the floor (the crate's "What a resonator stores"), which
/// for most inputs is far sooner. A NaN or an infinity in the pressure is
/// passed on and the bore is cleared after it.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_resonator::{Brass, HighestPitch, LowestPitch};
/// use tutti_units::Hz;
///
/// // A B-flat, the fourth harmonic of a bore on 116.5 Hz, at 48 kHz.
/// let lowest = LowestPitch::new(Hz::new(55.0)).unwrap();
/// let highest = HighestPitch::new(Hz::new(1_200.0)).unwrap();
/// let (mut horn, controls) = Brass::<f32>::new(Hz::new(466.0), lowest, highest);
/// assert_eq!(controls.harmonic.load().get(), 4);
/// let (declaration, _processor) = prepare_alone(&mut horn, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 5);
/// assert_eq!(declaration.latency().get().get(), 0);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Brass<F> {
    lowest: LowestPitch,
    highest: HighestPitch,
    /// `None`: the factor the range asks for.
    oversampling: Option<Option<OversamplingFactor>>,
    cells: BrassControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Brass<F> {
    /// An instrument sounding `pitch` as the fourth harmonic of its bore, built for the notes from
    /// `lowest` to `highest`, and the cells that move it: the lips unbent, and the dsp's default
    /// damping and bell.
    #[must_use]
    pub fn new(pitch: Hz, lowest: LowestPitch, highest: HighestPitch) -> (Self, BrassControls) {
        let defaults = dsp::BrassControls::DEFAULT;
        let controls = BrassControls {
            pitch: Param::new(pitch),
            harmonic: Param::new(Harmonic::default()),
            lip_offset: Param::new(Cents::new(0.0)),
            damping: Param::new(defaults.damping),
            reflection: Param::new(defaults.reflection),
        };
        let node = Self {
            lowest,
            highest,
            oversampling: None,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }

    /// The instrument with its loop at `factor` times the graph's rate whatever its range asks for
    /// (`None`: at the graph's rate). A factor under the range's own leaves a gap on its highest
    /// notes.
    #[must_use]
    pub const fn with_oversampling(mut self, factor: Option<OversamplingFactor>) -> Self {
        self.oversampling = Some(factor);
        self
    }
}

impl<F: Float> Node<F> for Brass<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let top = Hz::new(
            self.highest
                .get()
                .get()
                .min(rate.get() / 8.0)
                .max(self.lowest.get().get()),
        );
        let mut ports = Ports::new();
        let signal = ports.audio_input(ChannelMap::MONO);
        let pitch = Control::declare(
            &mut ports,
            self.cells.pitch.clone(),
            Offset::Octaves,
            self.lowest.get()..=top,
        );
        let harmonic = ports.setting(self.cells.harmonic.clone());
        let lip_offset = Control::declare(
            &mut ports,
            self.cells.lip_offset.clone(),
            Offset::Linear,
            -MAX_LIP_OFFSET..=MAX_LIP_OFFSET,
        );
        let damping = Control::declare(
            &mut ports,
            self.cells.damping.clone(),
            Offset::Linear,
            LipDamping::MIN..=LipDamping::MAX,
        );
        let reflection = Control::declare(
            &mut ports,
            self.cells.reflection.clone(),
            Offset::Linear,
            ReflectionPole::MIN..=ReflectionPole::MAX,
        );
        let out = ports.audio_output(ChannelMap::MONO);
        let values = [
            pitch.value(),
            lip_offset.value(),
            damping.value(),
            reflection.value(),
            harmonic.step(),
        ];
        // The dsp's lowest pitch is its longest bore: the highest harmonic of the lowest note.
        let longest = self.lowest.get().get() / f64::from(Harmonic::MAX.get());
        let bore_lowest = LowestPitch::new(Hz::new(longest.max(1.0))).unwrap_or(self.lowest);
        let mut bore = Bore {
            brass: match self.oversampling {
                None => dsp::Brass::new(bore_lowest, self.highest, rate),
                Some(factor) => {
                    dsp::Brass::with_oversampling(bore_lowest, self.highest, rate, factor)
                }
            },
            pitch,
            harmonic,
            lip_offset,
            damping,
            reflection,
            designed: DesignedValues::new(values),
        };
        bore.brass.retarget(&controls(values));
        ports.set_latency(bore.brass.latency());
        Ok(ports.finish(Runner::new(bore, signal, out, cx.config())))
    }
}

/// The dsp's controls for the values of the cells, the harmonic as its step.
fn controls([pitch, lip_offset, damping, reflection, step]: [f64; 5]) -> dsp::BrassControls {
    // `as` saturates, and a step is a small whole number.
    let harmonic = f64::from(Harmonic::from_step(step as u32).get());
    let lip = dsp::BrassControls::lip_for(Hz::new(pitch));
    dsp::BrassControls {
        frequency: Hz::new(pitch / harmonic),
        lip: Hz::new(lip.get() * Cents::new(lip_offset).to_pitch_ratio()),
        damping: LipDamping::clamped(damping),
        reflection: ReflectionPole::clamped(reflection),
    }
}

struct Bore<F: Float> {
    brass: dsp::Brass<F>,
    pitch: Control<Hz>,
    harmonic: Setting<Harmonic>,
    lip_offset: Control<Cents>,
    damping: Control<LipDamping>,
    reflection: Control<ReflectionPole>,
    designed: DesignedValues<5>,
}

impl<F: Float> Resonator<F> for Bore<F> {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.pitch.is_silent(inputs)
            && self.lip_offset.is_silent(inputs)
            && self.damping.is_silent(inputs)
            && self.reflection.is_silent(inputs)
    }

    fn aim(&mut self, at: Option<(&AudioInputs<'_, '_, F>, usize)>) {
        let values = match at {
            Some((inputs, frame)) => [
                self.pitch.value_at(inputs, frame),
                self.lip_offset.value_at(inputs, frame),
                self.damping.value_at(inputs, frame),
                self.reflection.value_at(inputs, frame),
                self.harmonic.step(),
            ],
            None => [
                self.pitch.value(),
                self.lip_offset.value(),
                self.damping.value(),
                self.reflection.value(),
                self.harmonic.step(),
            ],
        };
        if self.designed.update(values) {
            self.brass.retarget(&controls(values));
        }
    }

    fn advance(&mut self, frames: Samples) {
        self.brass.advance(frames);
    }

    fn process(
        &mut self,
        _inputs: &AudioInputs<'_, '_, F>,
        _range: Range<usize>,
        block: &mut Block<'_, F>,
    ) -> Result<(), BlockMismatch> {
        in_place(block, |signal| self.brass.process(signal))
    }

    /// The dsp's tail and the latency after it: the frames of silence in after which nothing more
    /// comes out.
    fn tail(&self) -> Tail {
        self.brass
            .tail(Idle::FLOOR)
            .then(Tail::Finite(self.brass.latency().get()))
    }

    fn holds_nothing(&self) -> bool {
        self.brass.tail_now(floor()) == Tail::None
    }

    fn is_at_rest(&self) -> bool {
        self.brass.is_at_rest()
    }

    fn reset(&mut self) {
        self.brass.reset();
    }
}
