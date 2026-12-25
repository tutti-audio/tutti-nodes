//! The piano note.

use crate::runner::{MAX_DECAY, Resonator, Runner, floor, in_place};
use core::array;
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_waveguide as dsp;
use tutti_dsp_waveguide::{
    Bridge, BridgeAdmittance, DecayPoint, Felt, FeltExponent, FeltHysteresis, FeltRelaxation,
    FeltStiffness, HammerControls, HammerMass, HighestPitch, Inharmonicity, LowestPitch,
    StrikePosition, StrikeSpeed, StringCount, StringDecay, StringImpedance, StruckControls,
};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::{ByUnit, Param, ParamValue};
use tutti_units::{Cents, Hz, Samples, Seconds, Tail, Unit};

/// The furthest [`PianoNoteControls::detune`] puts a string from the pitch, the dsp's limit.
const MAX_DETUNE: Cents = Cents::new(50.0);

/// The longest relaxation time of a felt, the dsp's.
const MAX_RELAXATION: Seconds = Seconds::new(0.01);

/// How many times a piano's figure at the pitch in force: 1 is a piano, 2 twice its figure and 0
/// none of it. It is finite and 0 or more; [`new`](Self::new) refuses anything else and never
/// clamps.
///
/// ```
/// use tutti_nodes_resonator::PianoRatio;
///
/// assert_eq!(PianoRatio::PIANO.get(), 1.0);
/// assert_eq!(PianoRatio::new(-1.0), None);
/// assert_eq!(PianoRatio::new(f64::INFINITY), None);
/// ```
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Unit)]
#[unit(range(min = 0.0, max = f64::MAX, neutral = 1.0))]
pub struct PianoRatio(f64);

impl PianoRatio {
    /// A piano's figure as it is.
    pub const PIANO: Self = Self(1.0);
}

impl ParamValue for PianoRatio {
    type Encoding = ByUnit;
}

/// The cells an app writes to move a [`PianoNote`]; clones share the cells.
#[derive(Clone, Debug)]
pub struct PianoNoteControls {
    /// The pitch of the note, clamped to the node's lowest up to its highest, and to at most an
    /// eighth of the sample rate. A control input adds octaves to it. A change while the note
    /// rings is heard at once and may click: a piano's note does not bend.
    pub pitch: Param<Hz>,
    /// How far each string is from the pitch, up to 50 cents either way; a note of fewer than
    /// three strings takes the first ones. A control input adds cents to each.
    pub detune: [Param<Cents>; 3],
    /// The wave impedance of one string. A control input adds to it, in kg/s.
    pub impedance: Param<StringImpedance>,
    /// The time to -60 dB at the fundamental, as a ratio to a piano's at the pitch in force
    /// ([`StringDecay::piano_at`]), the time it makes clamped to [`MAX_DECAY`]. A control input
    /// adds to the ratio. What the bridge takes comes beside it.
    pub decay: Param<PianoRatio>,
    /// The time to -60 dB at 4 kHz, or at twice the pitch where that is higher, as a ratio to a
    /// piano's there, clamped as [`decay`](Self::decay)'s. A control input adds to the ratio.
    pub high_decay: Param<PianoRatio>,
    /// Where the hammer strikes. A control input adds to it.
    pub position: Param<StrikePosition>,
    /// The admittance of the bridge the strings stand on, as a ratio to a piano's under the
    /// pitch in force ([`BridgeAdmittance::piano_at`]), the admittance it makes clamped to 1
    /// s/kg: 0 is a rigid bridge. A control input adds to the ratio.
    pub bridge: Param<PianoRatio>,
    /// The mass of the hammer. The five cells of the hammer are read on the grid, and each has a
    /// control input, added as it is at a strike's frame: here in kg.
    pub mass: Param<HammerMass>,
    /// The stiffness of the felt. A control input adds to it.
    pub stiffness: Param<FeltStiffness>,
    /// The exponent of the felt's force law. A control input adds to it.
    pub exponent: Param<FeltExponent>,
    /// The part of the felt's force that relaxes away. A control input adds to it.
    pub hysteresis: Param<FeltHysteresis>,
    /// The time the felt takes to relax, clamped to 0 up to 10 ms. A control input adds seconds
    /// to it.
    pub relaxation: Param<Seconds>,
    /// The inharmonicity `B` of the strings, which spreads their partials. A value written takes
    /// effect at the next strike that finds the note at rest (the node's "Stiffness"). It has no
    /// control input.
    pub inharmonicity: Param<Inharmonicity>,
}

/// One note of a piano, over tutti-dsp-waveguide's `StruckString`: one to three stiff strings on a
/// bridge, struck by a felt hammer. What comes out is the force on the bridge in newtons (an output
/// of 1.0 is 1 N), far above full scale for a hard blow, for a soundboard or a gain to take.
///
/// # Ports
///
/// 1. audio input 0: the strike, mono;
/// 2. audio inputs 1 to 14: the control inputs of the pitch (octaves), the three detunes (cents),
///    the impedance, the decay and high decay (seconds), the strike position, the bridge, and the
///    hammer's mass, stiffness, exponent, hysteresis and relaxation (seconds), mono;
/// 3. audio output 0: the force on the bridge, mono.
///
/// The string's controls are read on the [`GRID`](crate::GRID) and take effect at once, but for
/// its inharmonicity.
///
/// # A piano's decay and bridge
///
/// A piano's two decay times and its bridge differ from key to key, so their cells hold a
/// [`PianoRatio`] to the piano's figure at the pitch in force, and start at 1: one node that plays
/// the whole keyboard decays at each pitch as a piano does there, and a ratio written means the
/// same at every pitch. The pitch in force is the cell's with its control input, inside the node's
/// range. The other cells are the figures themselves.
///
/// The figures follow the pitch on the grid, as the pitch is taken, the ringing strings' too: the
/// loss of a string is that of the note it now plays. A change of pitch is already heard at once,
/// so there is nothing for them to wait for, as the stiffness waits.
///
/// For a time in seconds at one pitch, divide it by the piano's time there. The node is given no
/// time that stays the same while the pitch moves.
///
/// ```
/// use tutti_nodes_resonator::{PianoRatio, StringDecay};
/// use tutti_units::{Hz, Seconds};
///
/// // Ten seconds at the fundamental of the A at 440 Hz.
/// let StringDecay::Times { fundamental, .. } = StringDecay::piano_at(Hz::new(440.0)) else {
///     unreachable!("`piano_at` returns times")
/// };
/// let ratio = PianoRatio::new(10.0 / fundamental.get()).unwrap();
/// assert!((ratio.get() * fundamental.get() - Seconds::new(10.0).get()).abs() < 1e-9);
/// ```
///
/// # Stiffness
///
/// A string that sounds cannot take another inharmonicity without a click: its dispersion
/// all-passes and the length of its rails would change in one frame. So the node reads
/// [`PianoNoteControls::inharmonicity`] at a strike, and takes the value only when the note is
/// then at rest, with no sound stored and no hammer on its way. A note that rings keeps the one
/// it has, through any number of strikes; the value written is in force from the next strike
/// that finds it at rest, as the node leaves it once it has reported idle.
///
/// # Strikes
///
/// A strike is a frame of the strike input above 0 after one that is not, and its value is the
/// speed of the hammer in m/s, up to 10: a signal, as what a pluck is, whose height says how hard.
/// A gate that stays high strikes once, and a NaN keeps the state of the frame before. The hammer meets
/// the string whether it rings or not, with the hammer of its five cells, read on the grid, and what
/// their control inputs add at that frame. The dsp's `Hammer` states how a blow becomes brighter
/// with its speed.
///
/// # Range and oversampling
///
/// The node is built for the pitches [`LowestPitch`] to [`HighestPitch`] and a number of strings.
/// A strike near the nut needs a loop with frames on both sides, so the dsp takes the smallest
/// factor of 1, 2, 4 or 8 that gives the highest pitch 48 frames a period (its table is in the
/// dsp's `StruckString`); [`with_oversampling`](Self::with_oversampling) sets the factor whatever
/// the range.
///
/// # Latency, tail and idle
///
/// The latency is the dsp's: that of the half-bands an oversampled note comes down through, and
/// none at a factor of 1. The node reports idle once its inputs are silent and either the strings
/// are exactly at rest or their ring-out to [`Idle::FLOOR`](tutti_nodes_idle::Idle::FLOOR) after
/// any blow, and the latency after it, have passed, which it clears the note after. Once the
/// strike input has stopped, what the strings store is dropped as soon as it cannot reach the
/// floor under 1 N (the crate's "What a resonator stores"), which is far sooner. While the hammer
/// is on its way or on the strings neither happens. A NaN or an infinity in the strings is passed
/// on and the note is cleared after it.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_resonator::{HighestPitch, LowestPitch, PianoNote, StringCount};
/// use tutti_units::Hz;
///
/// let lowest = LowestPitch::new(Hz::new(55.0)).unwrap();
/// let highest = HighestPitch::new(Hz::new(1_000.0)).unwrap();
/// // A middle C of three strings.
/// let (mut note, controls) =
///     PianoNote::<f32>::new(Hz::new(261.63), lowest, highest, StringCount::Three);
/// assert_eq!(controls.mass.load().get(), 8.9e-3);
/// let (declaration, _processor) = prepare_alone(&mut note, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 15);
/// assert_eq!(declaration.latency().get().get(), 0);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct PianoNote<F> {
    lowest: LowestPitch,
    highest: HighestPitch,
    strings: StringCount,
    /// `None`: the factor the range asks for.
    oversampling: Option<Option<OversamplingFactor>>,
    cells: PianoNoteControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> PianoNote<F> {
    /// A note of `pitch` with `strings` strings, built for the pitches from `lowest` to
    /// `highest`, and the cells that move it: the dsp's default strings, a middle C's, with a
    /// piano's decay times and bridge at whatever pitch it plays, and the dsp's default hammer.
    #[must_use]
    pub fn new(
        pitch: Hz,
        lowest: LowestPitch,
        highest: HighestPitch,
        strings: StringCount,
    ) -> (Self, PianoNoteControls) {
        let string = StruckControls::DEFAULT;
        let hammer = HammerControls::DEFAULT;
        let controls = PianoNoteControls {
            pitch: Param::new(pitch),
            detune: string.detune.map(Param::new),
            impedance: Param::new(string.impedance),
            decay: Param::new(PianoRatio::PIANO),
            high_decay: Param::new(PianoRatio::PIANO),
            position: Param::new(string.strike),
            bridge: Param::new(PianoRatio::PIANO),
            mass: Param::new(hammer.mass),
            stiffness: Param::new(hammer.felt.stiffness),
            exponent: Param::new(hammer.felt.exponent),
            hysteresis: Param::new(hammer.felt.hysteresis),
            relaxation: Param::new(hammer.felt.relaxation.get()),
            inharmonicity: Param::new(string.inharmonicity),
        };
        let node = Self {
            lowest,
            highest,
            strings,
            oversampling: None,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }

    /// The note with its loop at `factor` times the graph's rate whatever its range asks for
    /// (`None`: at the graph's rate). A factor under the range's own leaves its highest notes with
    /// a strike further from the nut.
    #[must_use]
    pub const fn with_oversampling(mut self, factor: Option<OversamplingFactor>) -> Self {
        self.oversampling = Some(factor);
        self
    }
}

impl<F: Float> Node<F> for PianoNote<F> {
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
        let cells = &self.cells;
        let mut ports = Ports::new();
        let signal = ports.audio_input(ChannelMap::MONO);
        let linear = Offset::Linear;
        let pitch = Control::declare(
            &mut ports,
            cells.pitch.clone(),
            Offset::Octaves,
            self.lowest.get()..=top,
        );
        let detune = array::from_fn(|i| {
            Control::declare(
                &mut ports,
                cells.detune[i].clone(),
                linear,
                -MAX_DETUNE..=MAX_DETUNE,
            )
        });
        let strings = Strings {
            pitch,
            detune,
            impedance: Control::declare(
                &mut ports,
                cells.impedance.clone(),
                linear,
                StringImpedance::MIN..=StringImpedance::MAX,
            ),
            decay: Control::declare(
                &mut ports,
                cells.decay.clone(),
                linear,
                PianoRatio::MIN..=PianoRatio::MAX,
            ),
            high_decay: Control::declare(
                &mut ports,
                cells.high_decay.clone(),
                linear,
                PianoRatio::MIN..=PianoRatio::MAX,
            ),
            position: Control::declare(
                &mut ports,
                cells.position.clone(),
                linear,
                StrikePosition::MIN..=StrikePosition::MAX,
            ),
            bridge: Control::declare(
                &mut ports,
                cells.bridge.clone(),
                linear,
                PianoRatio::MIN..=PianoRatio::MAX,
            ),
        };
        let hammer = Hammer {
            mass: Control::declare(
                &mut ports,
                cells.mass.clone(),
                linear,
                HammerMass::MIN..=HammerMass::MAX,
            ),
            stiffness: Control::declare(
                &mut ports,
                cells.stiffness.clone(),
                linear,
                FeltStiffness::MIN..=FeltStiffness::MAX,
            ),
            exponent: Control::declare(
                &mut ports,
                cells.exponent.clone(),
                linear,
                FeltExponent::MIN..=FeltExponent::MAX,
            ),
            hysteresis: Control::declare(
                &mut ports,
                cells.hysteresis.clone(),
                linear,
                FeltHysteresis::MIN..=FeltHysteresis::MAX,
            ),
            relaxation: Control::declare(
                &mut ports,
                cells.relaxation.clone(),
                linear,
                Seconds::ZERO..=MAX_RELAXATION,
            ),
        };
        let out = ports.audio_output(ChannelMap::MONO);
        let values = strings.values(None::<(&AudioInputs<'_, '_, F>, usize)>);
        let inharmonicity = cells.inharmonicity.load();
        let mut note = Note {
            string: match self.oversampling {
                None => dsp::StruckString::new(self.lowest, self.highest, self.strings, rate),
                Some(factor) => dsp::StruckString::with_oversampling(
                    self.lowest,
                    self.highest,
                    self.strings,
                    rate,
                    factor,
                ),
            },
            strings,
            hammer_cells: hammer.cells(),
            hammer,
            stiffness_cell: cells.inharmonicity.clone(),
            inharmonicity,
            last_read: inharmonicity,
            values,
            designed: DesignedValues::new(values),
            high: false,
        };
        note.string.retarget(&controls(values, inharmonicity));
        ports.set_latency(note.string.latency());
        Ok(ports.finish(Runner::new(note, signal, out, cx.config())))
    }
}

/// The controls of the strings.
struct Strings {
    pitch: Control<Hz>,
    detune: [Control<Cents>; 3],
    impedance: Control<StringImpedance>,
    decay: Control<PianoRatio>,
    high_decay: Control<PianoRatio>,
    position: Control<StrikePosition>,
    bridge: Control<PianoRatio>,
}

impl Strings {
    fn values<F: Float>(&self, at: Option<(&AudioInputs<'_, '_, F>, usize)>) -> [f64; 9] {
        let [a, b, c] = &self.detune;
        match at {
            Some((inputs, frame)) => [
                self.pitch.value_at(inputs, frame),
                a.value_at(inputs, frame),
                b.value_at(inputs, frame),
                c.value_at(inputs, frame),
                self.impedance.value_at(inputs, frame),
                self.decay.value_at(inputs, frame),
                self.high_decay.value_at(inputs, frame),
                self.position.value_at(inputs, frame),
                self.bridge.value_at(inputs, frame),
            ],
            None => [
                self.pitch.value(),
                a.value(),
                b.value(),
                c.value(),
                self.impedance.value(),
                self.decay.value(),
                self.high_decay.value(),
                self.position.value(),
                self.bridge.value(),
            ],
        }
    }

    fn is_silent<F: Float>(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.pitch.is_silent(inputs)
            && self.detune.iter().all(|d| d.is_silent(inputs))
            && self.impedance.is_silent(inputs)
            && self.decay.is_silent(inputs)
            && self.high_decay.is_silent(inputs)
            && self.position.is_silent(inputs)
            && self.bridge.is_silent(inputs)
    }
}

/// The controls of the hammer: the cells read on the grid, the inputs at a strike.
struct Hammer {
    mass: Control<HammerMass>,
    stiffness: Control<FeltStiffness>,
    exponent: Control<FeltExponent>,
    hysteresis: Control<FeltHysteresis>,
    relaxation: Control<Seconds>,
}

impl Hammer {
    /// The five cells, in the order of the controls' fields.
    fn cells(&self) -> [f64; 5] {
        [
            self.mass.value(),
            self.stiffness.value(),
            self.exponent.value(),
            self.hysteresis.value(),
            self.relaxation.value(),
        ]
    }

    /// What the five control inputs add over the frames `range` of the call.
    fn modulations<'b, F: Float>(
        &self,
        inputs: &AudioInputs<'_, 'b, F>,
        range: Range<usize>,
    ) -> [Modulation<'b, F>; 5] {
        [
            self.mass.modulation(inputs, range.clone()),
            self.stiffness.modulation(inputs, range.clone()),
            self.exponent.modulation(inputs, range.clone()),
            self.hysteresis.modulation(inputs, range.clone()),
            self.relaxation.modulation(inputs, range),
        ]
    }

    fn is_silent<F: Float>(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.mass.is_silent(inputs)
            && self.stiffness.is_silent(inputs)
            && self.exponent.is_silent(inputs)
            && self.hysteresis.is_silent(inputs)
            && self.relaxation.is_silent(inputs)
    }
}

/// The hammer of the `cells` and what `added` puts on them at frame `i` of its range.
fn hammer<F: Float>(cells: [f64; 5], added: &[Modulation<'_, F>; 5], i: usize) -> HammerControls {
    let [mass, stiffness, exponent, hysteresis, relaxation] =
        array::from_fn(|k| added[k].law.apply(cells[k], added[k].offset(i)));
    HammerControls {
        mass: HammerMass::clamped(mass),
        felt: Felt {
            stiffness: FeltStiffness::clamped(stiffness),
            exponent: FeltExponent::clamped(exponent),
            hysteresis: FeltHysteresis::clamped(hysteresis),
            relaxation: FeltRelaxation::new(Seconds::new(
                relaxation.clamp(0.0, MAX_RELAXATION.get()),
            ))
            .unwrap_or(HammerControls::DEFAULT.felt.relaxation),
        },
    }
}

fn controls(values: [f64; 9], inharmonicity: Inharmonicity) -> StruckControls {
    let [
        pitch,
        a,
        b,
        c,
        impedance,
        decay,
        high_decay,
        position,
        bridge,
    ] = values;
    let pitch = Hz::new(pitch);
    let (fundamental, high) = match StringDecay::piano_at(pitch) {
        StringDecay::Times { fundamental, high } => (fundamental, high),
        // `piano_at` returns times.
        StringDecay::Piano | StringDecay::Unbounded => (
            MAX_DECAY,
            DecayPoint {
                frequency: pitch,
                time: MAX_DECAY,
            },
        ),
    };
    let times = |ratio: f64, piano: Seconds| {
        Seconds::new((ratio * piano.get()).clamp(0.0, MAX_DECAY.get()))
    };
    StruckControls {
        frequency: pitch,
        inharmonicity,
        detune: [Cents::new(a), Cents::new(b), Cents::new(c)],
        impedance: StringImpedance::clamped(impedance),
        decay: StringDecay::Times {
            fundamental: times(decay, fundamental),
            high: DecayPoint {
                frequency: high.frequency,
                time: times(high_decay, high.time),
            },
        },
        strike: StrikePosition::clamped(position),
        bridge: Bridge::Admittance(BridgeAdmittance::clamped(
            bridge * BridgeAdmittance::piano_at(pitch).get(),
        )),
    }
}

struct Note<F: Float> {
    string: dsp::StruckString<F>,
    strings: Strings,
    hammer: Hammer,
    /// The hammer's cells as of the last point of the grid.
    hammer_cells: [f64; 5],
    stiffness_cell: Param<Inharmonicity>,
    /// The inharmonicity the strings have: the cell's as of the last strike from rest.
    inharmonicity: Inharmonicity,
    /// The cell's value as last read, at a point of the grid or at a strike.
    last_read: Inharmonicity,
    /// The values of the strings' controls the strings have.
    values: [f64; 9],
    designed: DesignedValues<9>,
    /// Whether the last frame of the strike input that was a number was above 0.
    high: bool,
}

impl<F: Float> Resonator<F> for Note<F> {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.strings.is_silent(inputs) && self.hammer.is_silent(inputs)
    }

    fn aim(&mut self, at: Option<(&AudioInputs<'_, '_, F>, usize)>) {
        self.hammer_cells = self.hammer.cells();
        // Taken at a strike; read here too, so a write wakes the node once.
        self.last_read = self.stiffness_cell.load();
        let values = self.strings.values(at);
        if self.designed.update(values) {
            self.values = values;
            self.string.retarget(&controls(values, self.inharmonicity));
        }
    }

    fn advance(&mut self, frames: Samples) {
        // The frames the node is not called for have a silent strike input.
        if frames > Samples::ZERO {
            self.high = false;
        }
    }

    fn process(
        &mut self,
        inputs: &AudioInputs<'_, '_, F>,
        range: Range<usize>,
        block: &mut Block<'_, F>,
    ) -> Result<(), BlockMismatch> {
        let added = self.hammer.modulations(inputs, range);
        let (string, cells, high) = (&mut self.string, self.hammer_cells, &mut self.high);
        let (cell, inharmonicity) = (&self.stiffness_cell, &mut self.inharmonicity);
        let last_read = &mut self.last_read;
        let values = self.values;
        in_place(block, |signal| {
            for (i, sample) in signal.iter_mut().enumerate() {
                let speed: f64 = (*sample).into();
                if !speed.is_nan() {
                    if speed > 0.0 && !*high {
                        // A speed above 0 and at most the largest is in range.
                        if let Some(speed) = StrikeSpeed::new(speed.min(StrikeSpeed::MAX.get())) {
                            // At rest the strings take another stiffness with no click.
                            if string.is_at_rest() {
                                let wanted = cell.load();
                                *last_read = wanted;
                                if wanted != *inharmonicity {
                                    *inharmonicity = wanted;
                                    string.retarget(&controls(values, wanted));
                                }
                            }
                            string.strike(&hammer(cells, &added, i), speed);
                        }
                    }
                    *high = speed > 0.0;
                }
                *sample = string.tick();
            }
            if !string.is_finite() {
                string.reset();
            }
        })
    }

    /// The dsp's tail after any blow and the latency after it, unknown while the hammer is on its
    /// way or on the strings.
    fn tail(&self) -> Tail {
        self.string
            .tail(Idle::FLOOR)
            .then(Tail::Finite(self.string.latency().get()))
    }

    fn holds_nothing(&self) -> bool {
        self.string.tail_now(floor()) == Tail::None
    }

    fn is_at_rest(&self) -> bool {
        self.string.is_at_rest()
    }

    fn reset(&mut self) {
        self.string.reset();
        self.high = false;
    }

    fn wakes(&self) -> bool {
        self.stiffness_cell.load() != self.last_read
    }
}
