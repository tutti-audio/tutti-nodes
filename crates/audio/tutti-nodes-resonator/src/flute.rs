//! The flute.

use crate::runner::{Resonator, Runner, in_place};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{Block, BlockMismatch, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_waveguide as dsp;
use tutti_dsp_waveguide::{JetRatio, LowestPitch, ReflectionPole};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_nodes_idle::Idle;
use tutti_param::Param;
use tutti_units::{Hz, Normalized, Samples, Tail};

/// The cells an app writes to move a [`Flute`]; clones share the cells.
#[derive(Clone, Debug)]
pub struct FluteControls {
    /// The pitch, clamped to the node's lowest up to an eighth of the sample rate. A control input
    /// adds octaves to it.
    pub frequency: Param<Hz>,
    /// The jet's delay as a fraction of the period, 0.05 to 1: 0.5 sounds the tuned pitch and
    /// 0.25 overblows to the octave. A control input adds to it, and the sum stops at the ends.
    pub jet: Param<JetRatio>,
    /// The pole of the bore's reflection filter, -0.99 to 0: nearer -0.99 is darker, and at 0
    /// nothing is radiated. A control input adds to it, and the sum stops at the ends.
    pub reflection: Param<ReflectionPole>,
    /// The turbulence of the breath, seeded white noise as a fraction of the pressure. A control
    /// input adds to it.
    pub noise: Param<Normalized>,
}

/// A flute, over tutti-dsp-waveguide's `Flute`: an open bore driven by an air jet, blown by the
/// pressure on its input.
///
/// # Ports
///
/// 1. audio input 0: the mouth pressure, mono;
/// 2. audio inputs 1 to 4: the control inputs of the frequency (octaves), the jet ratio, the
///    reflection pole and the noise, mono;
/// 3. audio output 0: the pressure radiated from the far end, mono.
///
/// The controls are read on the [`GRID`](crate::GRID), and take effect at once.
///
/// # Latency, tail and idle
///
/// The latency is none. Once the pressure has been 0 for the dsp's ring-out to
/// [`Idle::FLOOR`](tutti_nodes_idle::Idle::FLOOR), or the bore and the jet are exactly at rest, the
/// node clears the flute, at the frame that happens, and it reports idle once its inputs are silent
/// too. A control moved during the ring-out starts the count again. The dsp's figure is loose, so
/// the node reports later than the ring ends.
///
/// Clearing the flute silences its bore and jet; the breath's noise keeps its place, so the next
/// breath takes it up where the last one left it. The bore still holds a residue under the floor
/// when it is cleared, so the clear falls at one frame whatever the renderer's blocks are: the
/// output is the same bits at any block length and whether or not the node is skipped. A NaN or an
/// infinity in the pressure is passed on and the flute is cleared at the end of that block.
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
            reflection: Param::new(defaults.reflection),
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
        let reflection = Control::declare(
            &mut ports,
            self.cells.reflection.clone(),
            Offset::Linear,
            ReflectionPole::MIN..=ReflectionPole::MAX,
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
            reflection.value(),
            noise.value(),
        ];
        let mut bore = Bore {
            flute: dsp::Flute::new(self.lowest, rate),
            frequency,
            jet,
            reflection,
            noise,
            designed: DesignedValues::new(values),
            silent: 0,
            cleared: true,
        };
        bore.flute.retarget(&controls(values));
        Ok(ports.finish(Runner::new(bore, signal, out)))
    }
}

fn controls([frequency, jet, reflection, noise]: [f64; 4]) -> dsp::FluteControls {
    dsp::FluteControls {
        frequency: Hz::new(frequency),
        jet: JetRatio::clamped(jet),
        reflection: ReflectionPole::clamped(reflection),
        noise: Normalized::clamped(noise),
    }
}

struct Bore<F: Float> {
    flute: dsp::Flute<F>,
    frequency: Control<Hz>,
    jet: Control<JetRatio>,
    reflection: Control<ReflectionPole>,
    noise: Control<Normalized>,
    designed: DesignedValues<4>,
    /// The frames of no pressure since the last breath, or since a control moved after it.
    silent: usize,
    /// Whether the flute has been cleared since the last breath, so it is exactly at rest.
    cleared: bool,
}

impl<F: Float> Resonator<F> for Bore<F> {
    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.frequency.is_silent(inputs)
            && self.jet.is_silent(inputs)
            && self.reflection.is_silent(inputs)
            && self.noise.is_silent(inputs)
    }

    fn aim(&mut self, at: Option<(&AudioInputs<'_, '_, F>, usize)>) {
        let values = match at {
            Some((inputs, frame)) => [
                self.frequency.value_at(inputs, frame),
                self.jet.value_at(inputs, frame),
                self.reflection.value_at(inputs, frame),
                self.noise.value_at(inputs, frame),
            ],
            None => [
                self.frequency.value(),
                self.jet.value(),
                self.reflection.value(),
                self.noise.value(),
            ],
        };
        if self.designed.update(values) {
            self.flute.retarget(&controls(values));
            // The dsp's ring-out is that of the controls it has.
            self.silent = 0;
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
            for x in signal {
                let pressure = *x;
                *x = self.flute.tick(pressure);
                if pressure != F::ZERO {
                    self.silent = 0;
                    self.cleared = false;
                } else if !self.cleared {
                    self.silent = self.silent.saturating_add(1);
                    let rung_out = match self.flute.tail(Idle::FLOOR) {
                        Tail::Finite(tail) => self.silent >= tail.get(),
                        _ => false,
                    };
                    if rung_out || self.flute.is_at_rest() {
                        self.silence();
                    }
                }
            }
            if !self.flute.is_finite() {
                self.silence();
            }
        })
    }

    /// Unknown: the node counts the dsp's ring-out itself, frame by frame, so that the frame the
    /// residue is cleared at does not depend on where the blocks are cut.
    fn tail(&self) -> Tail {
        Tail::Unknown
    }

    fn is_at_rest(&self) -> bool {
        self.cleared
    }

    fn reset(&mut self) {
        self.silence();
        self.flute.restart();
    }
}

impl<F: Float> Bore<F> {
    /// Silences the bore and the jet. The breath keeps its place in its noise, which frames of no
    /// pressure do not move.
    fn silence(&mut self) {
        self.flute.reset();
        self.cleared = true;
    }
}
