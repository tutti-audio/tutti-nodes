//! The bowed string.

use crate::runner::{GRID, MAX_DECAY, Resonator, Runner, floor, in_place};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_fir::OversamplingFactor;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_waveguide as dsp;
use tutti_dsp_waveguide::{BowedControls, CaptureVelocity, HighestPitch, LowestPitch};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Amplitude, Hz, Normalized, Samples, Seconds, Tail};

/// The cells an app writes to move a [`BowedString`]; clones share the cells. Positions run from
/// the nut (0) to the bridge (1).
#[derive(Clone, Debug)]
pub struct BowedStringControls {
    /// The pitch, clamped to the node's lowest up to its highest, and to at most an eighth of the
    /// sample rate. A control input adds octaves to it.
    pub frequency: Param<Hz>,
    /// The time to -60 dB of the string without the bow, clamped to 0 up to
    /// [`MAX_DECAY`]. A control input adds seconds to it.
    pub decay: Param<Seconds>,
    /// Where the bow touches the string. A control input adds to it.
    pub bow: Param<Normalized>,
    /// Where the output is read. A control input adds to it.
    pub pickup: Param<Normalized>,
    /// The bow's force: at 0 the bow is off the string. A control input adds to it, at every
    /// frame.
    pub force: Param<Normalized>,
    /// The speed below which the bow holds the string at full force, in the velocity signal's
    /// units, clamped to 0 up to 1000. A control input adds to it.
    pub capture: Param<Amplitude>,
}

/// A bowed string, over tutti-dsp-waveguide's `BowedString`: a waveguide string with the friction
/// of a bow at one point.
///
/// # Ports
///
/// 1. audio input 0: the bow's velocity, mono;
/// 2. audio inputs 1 to 6: the control inputs of the frequency (octaves), the decay (seconds), the
///    bow position, the pickup position, the force and the capture velocity, mono;
/// 3. audio output 0: the string at the pickup, mono.
///
/// The controls are read on the [`GRID`], and the force's input at every frame; the
/// pitch glides to a new value over the grid's frames.
///
/// # Range and oversampling
///
/// The node is built for a pitch range, [`LowestPitch`] to [`HighestPitch`], and neither end has a
/// default. A bow goes from
/// sticking to slipping on a whole frame, so a high note is off its pitch unless the string's loop
/// runs faster than the graph: the dsp takes the smallest factor of 1, 2 or 4 that keeps the pitch
/// within 3.5 cents up to the highest (its table is in the dsp's `BowedString`). A highest above an
/// eighth of the sample rate, the highest the model plays, counts as that.
/// [`with_oversampling`](Self::with_oversampling) sets the factor whatever the range.
///
/// # Latency, tail and idle
///
/// The latency is the dsp's: that of the half-bands an oversampled string comes down through, and
/// none at a factor of 1. The node reports idle once its inputs are silent and either the string is
/// exactly at rest or its ring-out to [`Idle::FLOOR`](tutti_nodes_idle::Idle::FLOOR), and the
/// latency after it, have passed, which it clears the string after. A silent velocity under a force above 0 is a still bow: it
/// cuts the string in two, and the dsp states a figure of its own for that ring-out. Once the input has stopped, what it stores is
/// dropped as soon as it cannot reach the floor (the crate's "What a resonator stores"), which
/// for most inputs is far sooner. A NaN or an
/// infinity in the velocity is passed on and the string is cleared after it.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_resonator::{BowedString, HighestPitch, LowestPitch};
/// use tutti_units::{Hz, Normalized};
///
/// let lowest = |hz| LowestPitch::new(Hz::new(hz)).unwrap();
/// let highest = |hz| HighestPitch::new(Hz::new(hz)).unwrap();
/// // 48 kHz.
/// let config = RenderConfig::default();
///
/// // A cello's range, up to 1 kHz, is on pitch at the graph's rate: no latency.
/// let (mut cello, controls) =
///     BowedString::<f32>::new(Hz::new(130.8), lowest(65.0), highest(1_000.0));
/// controls.force.store(Normalized::new(0.7).unwrap());
/// let (declaration, _processor) = prepare_alone(&mut cello, &config)?;
/// assert_eq!(declaration.audio_inputs().len(), 7);
/// assert_eq!(declaration.latency().get().get(), 0);
///
/// // A violin's, up to 3.5 kHz, takes a factor of 2, and the half-bands' latency with it.
/// let (mut violin, _controls) =
///     BowedString::<f32>::new(Hz::new(440.0), lowest(196.0), highest(3_500.0));
/// let (declaration, _processor) = prepare_alone(&mut violin, &config)?;
/// assert_eq!(declaration.latency().get().get(), 33);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct BowedString<F> {
    lowest: LowestPitch,
    highest: HighestPitch,
    /// `None`: the factor the range asks for.
    oversampling: Option<Option<OversamplingFactor>>,
    cells: BowedStringControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> BowedString<F> {
    /// A string of `frequency` built for the pitches from `lowest` to `highest`, and the cells that
    /// move it: the dsp's default decay, positions and capture velocity, and a force of 0.5.
    #[must_use]
    pub fn new(
        frequency: Hz,
        lowest: LowestPitch,
        highest: HighestPitch,
    ) -> (Self, BowedStringControls) {
        let defaults = BowedControls::DEFAULT;
        let controls = BowedStringControls {
            frequency: Param::new(frequency),
            decay: Param::new(defaults.decay.unwrap_or(MAX_DECAY)),
            bow: Param::new(defaults.bow),
            pickup: Param::new(defaults.pickup),
            force: Param::new(Normalized::clamped(0.5)),
            capture: Param::new(Amplitude::clamped(defaults.capture.get())),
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

    /// The string with its loop at `factor` times the graph's rate whatever its range asks for
    /// (`None`: at the graph's rate). A factor under the range's own leaves its highest notes
    /// further from their pitch.
    #[must_use]
    pub const fn with_oversampling(mut self, factor: Option<OversamplingFactor>) -> Self {
        self.oversampling = Some(factor);
        self
    }
}

impl<F: Float> Node<F> for BowedString<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let mut ports = Ports::new();
        let signal = ports.audio_input(ChannelMap::MONO);
        let frequency = Control::declare(
            &mut ports,
            self.cells.frequency.clone(),
            Offset::Octaves,
            self.lowest.get()
                ..=Hz::new(
                    self.highest
                        .get()
                        .get()
                        .min(rate.get() / 8.0)
                        .max(self.lowest.get().get()),
                ),
        );
        let decay = Control::declare(
            &mut ports,
            self.cells.decay.clone(),
            Offset::Linear,
            Seconds::ZERO..=MAX_DECAY,
        );
        let unit = |ports: &mut Ports, cell: &Param<Normalized>| {
            Control::declare(
                ports,
                cell.clone(),
                Offset::Linear,
                Normalized::MIN..=Normalized::MAX,
            )
        };
        let bow = unit(&mut ports, &self.cells.bow);
        let pickup = unit(&mut ports, &self.cells.pickup);
        let force = unit(&mut ports, &self.cells.force);
        let capture = Control::declare(
            &mut ports,
            self.cells.capture.clone(),
            Offset::Linear,
            Amplitude::clamped(0.0)..=Amplitude::clamped(1_000.0),
        );
        let out = ports.audio_output(ChannelMap::MONO);
        let cells = Cells {
            frequency,
            decay,
            bow,
            pickup,
            capture,
        };
        let values = cells.values(None::<(&AudioInputs<'_, '_, F>, usize)>);
        let mut bowed = Bowed {
            string: match self.oversampling {
                None => dsp::BowedString::new(self.lowest, self.highest, rate),
                Some(factor) => {
                    dsp::BowedString::with_oversampling(self.lowest, self.highest, rate, factor)
                }
            },
            force_cell: force.value(),
            force,
            designed: DesignedValues::new(values),
            cells,
        };
        bowed.string.retarget(&controls(values));
        ports.set_latency(bowed.string.latency());
        Ok(ports.finish(Runner::new(bowed, signal, out, cx.config())))
    }
}

/// The controls the string is designed from; the force is not one of them.
struct Cells {
    frequency: Control<Hz>,
    decay: Control<Seconds>,
    bow: Control<Normalized>,
    pickup: Control<Normalized>,
    capture: Control<Amplitude>,
}

impl Cells {
    fn values<F: Float>(&self, at: Option<(&AudioInputs<'_, '_, F>, usize)>) -> [f64; 5] {
        match at {
            Some((inputs, frame)) => [
                self.frequency.value_at(inputs, frame),
                self.decay.value_at(inputs, frame),
                self.bow.value_at(inputs, frame),
                self.pickup.value_at(inputs, frame),
                self.capture.value_at(inputs, frame),
            ],
            None => [
                self.frequency.value(),
                self.decay.value(),
                self.bow.value(),
                self.pickup.value(),
                self.capture.value(),
            ],
        }
    }
}

fn controls([frequency, decay, bow, pickup, capture]: [f64; 5]) -> BowedControls {
    BowedControls {
        frequency: Hz::new(frequency),
        decay: Some(Seconds::new(decay)),
        bow: Normalized::clamped(bow),
        pickup: Normalized::clamped(pickup),
        capture: CaptureVelocity::new(capture).unwrap_or(BowedControls::DEFAULT.capture),
    }
}

struct Bowed<F: Float> {
    string: dsp::BowedString<F>,
    cells: Cells,
    force: Control<Normalized>,
    /// The force cell as of the last point of the grid.
    force_cell: f64,
    designed: DesignedValues<5>,
}

impl<F: Float> Resonator<F> for Bowed<F> {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.cells.frequency.is_silent(inputs)
            && self.cells.decay.is_silent(inputs)
            && self.cells.bow.is_silent(inputs)
            && self.cells.pickup.is_silent(inputs)
            && self.cells.capture.is_silent(inputs)
            && self.force.is_silent(inputs)
    }

    fn aim(&mut self, at: Option<(&AudioInputs<'_, '_, F>, usize)>) {
        self.force_cell = self.force.value();
        let values = self.cells.values(at);
        if self.designed.update(values) {
            // With no inputs to read, the node is being added: there is nothing to glide from.
            match at {
                Some(_) => self
                    .string
                    .retarget_in(&controls(values), Samples::new(GRID)),
                None => self.string.retarget(&controls(values)),
            }
        }
    }

    fn advance(&mut self, frames: Samples) {
        self.string.advance(frames);
    }

    fn process(
        &mut self,
        inputs: &AudioInputs<'_, '_, F>,
        range: Range<usize>,
        block: &mut Block<'_, F>,
    ) -> Result<(), BlockMismatch> {
        let force = self.force.modulation(inputs, range);
        let (string, cell) = (&mut self.string, self.force_cell);
        in_place(block, |signal| {
            for (i, sample) in signal.iter_mut().enumerate() {
                let at = force.law.apply(cell, force.offset(i));
                *sample = string.tick(*sample, Normalized::clamped(at));
            }
            if !string.is_finite() {
                string.reset();
            }
        })
    }

    /// The dsp's tail and the latency after it: the frames of silence in after which nothing more
    /// comes out.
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
    }
}
