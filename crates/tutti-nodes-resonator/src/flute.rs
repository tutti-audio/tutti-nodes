//! The flute.

use crate::runner::{Resonator, Runner, floor, in_place};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_waveguide as dsp;
use tutti_dsp_waveguide::{JetOffset, JetRatio, LowestPitch};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_param::Param;
use tutti_units::{Hz, Normalized, Samples, Tail};

/// The cells an app writes to move a [`Flute`]; clones share the cells.
#[derive(Clone, Debug)]
pub struct FluteControls {
    /// The pitch, clamped to the node's lowest up to an eighth of the sample rate. A control input
    /// adds octaves to it.
    pub frequency: Param<Hz>,
    /// The jet's delay at a mouth pressure of 1, as a fraction of the period, 0.05 to 1: 0.25
    /// sounds the tuned pitch and 0.125 overblows to the octave. A control input adds to it, and
    /// the sum stops at the ends.
    pub jet: Param<JetRatio>,
    /// How far the edge of the mouth hole stands from the middle of the jet, 0.05 to 1: the
    /// further, the stronger the even harmonics. A control input adds to it, and the sum stops at
    /// the ends.
    pub offset: Param<JetOffset>,
    /// The turbulence of the breath, seeded white noise added to the jet's source. A control input
    /// adds to it.
    pub noise: Param<Normalized>,
}

/// A flute, over tutti-dsp-waveguide's `Flute`: an open bore driven by an air jet, blown by the
/// pressure on its input.
///
/// A pressure of 1 is the blow the note is in tune at.
///
/// # Limits
///
/// - **It speaks from a pressure of about 0.55.** Under that it sounds a higher mode in place of
///   its note.
/// - **A hard attack starts on the octave**: a pressure that jumps to 2 or more does so at C4 and
///   C5 (the dsp's `Flute` gives the other notes). Raise the pressure over some time to blow
///   harder and keep the note.
///
/// # Ports
///
/// 1. audio input 0: the mouth pressure, mono;
/// 2. audio inputs 1 to 4: the control inputs of the frequency (octaves), the jet ratio, the
///    jet offset and the noise, mono;
/// 3. audio output 0: what the mouth hole radiates, mono.
///
/// The controls are read on the [`GRID`](crate::GRID), and take effect at once.
///
/// # Latency, tail and idle
///
/// The latency is none. The node clears the flute once nothing its bore and jet store can reach
/// [`Idle::FLOOR`](tutti_nodes_idle::Idle::FLOOR) at the output (the dsp's `tail_now`), and it
/// reports idle once its inputs are silent and the flute is cleared or exactly at rest.
///
/// Clearing the flute silences its bore and jet; the breath's noise keeps its place, so the next
/// breath takes it up where the last one left it. The bore still holds a residue under the floor
/// when it is cleared, so the clear falls at a frame of the graph's outputs whatever the
/// renderer's blocks are: the output is the same bits at any block length and whether or not the
/// node is skipped. A NaN or an infinity in the pressure is passed on and the flute is cleared at
/// the end of that block.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_resonator::Flute;
/// use tutti_units::{Hz, Normalized};
///
/// let (mut flute, controls) = Flute::<f32>::new(Hz::new(440.0));
/// controls.noise.store(Normalized::new(0.1).unwrap());
/// let (declaration, _processor) = prepare_alone(&mut flute, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 5);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Flute<F> {
    lowest: LowestPitch,
    cells: FluteControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Flute<F> {
    /// A flute at `frequency`, and the cells that move it: the dsp's default jet, bore and breath,
    /// and [`LowestPitch::DEFAULT`].
    #[must_use]
    pub fn new(frequency: Hz) -> (Self, FluteControls) {
        let defaults = dsp::FluteControls::DEFAULT;
        let controls = FluteControls {
            frequency: Param::new(frequency),
            jet: Param::new(defaults.jet),
            offset: Param::new(defaults.offset),
            noise: Param::new(defaults.noise),
        };
        let node = Self {
            lowest: LowestPitch::DEFAULT,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }

    /// The flute with room for pitches down to `lowest`.
    #[must_use]
    pub const fn with_lowest(mut self, lowest: LowestPitch) -> Self {
        self.lowest = lowest;
        self
    }
}

impl<F: Float> Node<F> for Flute<F> {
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
            self.lowest.get()..=Hz::new(rate.get() / 8.0),
        );
        let jet = Control::declare(
            &mut ports,
            self.cells.jet.clone(),
            Offset::Linear,
            JetRatio::MIN..=JetRatio::MAX,
        );
        let offset = Control::declare(
            &mut ports,
            self.cells.offset.clone(),
            Offset::Linear,
            JetOffset::MIN..=JetOffset::MAX,
        );
        let noise = Control::declare(
            &mut ports,
            self.cells.noise.clone(),
            Offset::Linear,
            Normalized::MIN..=Normalized::MAX,
        );
        let out = ports.audio_output(ChannelMap::MONO);
        let values = [
            frequency.value(),
            jet.value(),
            offset.value(),
            noise.value(),
        ];
        let mut bore = Bore {
            flute: dsp::Flute::new(self.lowest, rate),
            frequency,
            jet,
            offset,
            noise,
            designed: DesignedValues::new(values),
        };
        bore.flute.retarget(&controls(values));
        Ok(ports.finish(Runner::new(bore, signal, out, cx.config())))
    }
}

fn controls([frequency, jet, offset, noise]: [f64; 4]) -> dsp::FluteControls {
    dsp::FluteControls {
        frequency: Hz::new(frequency),
        jet: JetRatio::clamped(jet),
        offset: JetOffset::clamped(offset),
        noise: Normalized::clamped(noise),
    }
}

struct Bore<F: Float> {
    flute: dsp::Flute<F>,
    frequency: Control<Hz>,
    jet: Control<JetRatio>,
    offset: Control<JetOffset>,
    noise: Control<Normalized>,
    designed: DesignedValues<4>,
}

impl<F: Float> Resonator<F> for Bore<F> {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.frequency.is_silent(inputs)
            && self.jet.is_silent(inputs)
            && self.offset.is_silent(inputs)
            && self.noise.is_silent(inputs)
    }

    fn aim(&mut self, at: Option<(&AudioInputs<'_, '_, F>, usize)>) {
        let values = match at {
            Some((inputs, frame)) => [
                self.frequency.value_at(inputs, frame),
                self.jet.value_at(inputs, frame),
                self.offset.value_at(inputs, frame),
                self.noise.value_at(inputs, frame),
            ],
            None => [
                self.frequency.value(),
                self.jet.value(),
                self.offset.value(),
                self.noise.value(),
            ],
        };
        if self.designed.update(values) {
            self.flute.retarget(&controls(values));
        }
    }

    fn advance(&mut self, frames: Samples) {
        self.flute.advance(frames);
    }

    fn process(
        &mut self,
        _inputs: &AudioInputs<'_, '_, F>,
        _range: Range<usize>,
        block: &mut Block<'_, F>,
    ) -> Result<(), BlockMismatch> {
        in_place(block, |signal| {
            for x in signal.iter_mut() {
                *x = self.flute.tick(*x);
            }
            // The noise keeps its place, which the dsp's own `process` would not leave it.
            if !self.flute.is_finite() {
                self.flute.reset();
            }
        })
    }

    fn tail(&self) -> Tail {
        Tail::Unknown
    }

    fn holds_nothing(&self) -> bool {
        self.flute.tail_now(floor()) == Tail::None
    }

    fn is_at_rest(&self) -> bool {
        self.flute.is_at_rest()
    }

    /// The breath's noise keeps its place.
    fn reset(&mut self) {
        self.flute.reset();
    }
}
