//! What the analog-circuit filters share: the three controls, the ports and the aim.

use crate::design::{cutoff_range, drive_range};
use crate::runner::{Aim, Runner, section_engine};
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_section::{Filter, Section};
use tutti_graph_controls::{Control, Ports};
use tutti_graph_node::{AudioInputs, Declaration, Processor};
use tutti_param::{Controls, Param};
use tutti_units::{Drive, Hz, Resonance, SampleRate};

/// The knobs of a [`Ladder`](crate::Ladder), [`DiodeLadder`](crate::DiodeLadder) or
/// [`SallenKey`](crate::SallenKey): cutoff, resonance and drive.
///
/// Clones are the same knobs, so any thread can have one.
///
/// The node limits the cutoff to [`MIN_CUTOFF`](crate::MIN_CUTOFF) up to 0.499 of the sample rate,
/// the resonance to 0 up to 1 and the drive to [`MIN_DRIVE`](crate::MIN_DRIVE) up to
/// [`MAX_DRIVE`](crate::MAX_DRIVE) (1000, or 60 dB), after the control input has moved them. A knob
/// keeps what you wrote.
#[derive(Clone, Debug, Controls)]
pub struct AnalogControls {
    /// The cutoff. A control input moves it in octaves.
    pub cutoff: Param<Hz>,
    /// How much of the output is fed back, which makes a peak at the cutoff.
    ///
    /// At 1 the filter oscillates by itself. A control input adds to it.
    pub resonance: Param<Resonance>,
    /// The gain into the filter, which makes a saturating model distort. A control input adds to
    /// it.
    pub drive: Param<Drive>,
}

impl AnalogControls {
    /// The cells at `cutoff`, `resonance` and `drive`.
    pub(crate) fn new(cutoff: Hz, resonance: Resonance, drive: Drive) -> Self {
        Self {
            cutoff: Param::new(cutoff),
            resonance: Param::new(resonance),
            drive: Param::new(drive),
        }
    }
}

/// A circuit's design from the three controls.
pub(crate) trait Circuit<F: Float>: Send + 'static {
    /// The section the dsp `Filter` runs.
    type Design: Section<Sample = F, State: Send> + Send;

    /// The design, with the cutoff and the drive moved into the dsp's ranges.
    fn design(
        &self,
        cutoff: Hz,
        resonance: Resonance,
        drive: Drive,
        rate: SampleRate,
    ) -> Self::Design;
}

struct Voiced<C> {
    circuit: C,
    cutoff: Control<Hz>,
    resonance: Control<Resonance>,
    drive: Control<Drive>,
}

impl<F: Float, C: Circuit<F>> Aim<F, 3> for Voiced<C> {
    type Design = C::Design;
    type Engine = Filter<C::Design>;

    fn engine(&self, initial: &C::Design, width: ChannelCount) -> Filter<C::Design> {
        section_engine(*initial, width)
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.cutoff.is_silent(inputs)
            && self.resonance.is_silent(inputs)
            && self.drive.is_silent(inputs)
    }

    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 3] {
        [
            self.cutoff.value_at(inputs, frame),
            self.resonance.value_at(inputs, frame),
            self.drive.value_at(inputs, frame),
        ]
    }

    fn values(&self) -> [f64; 3] {
        [
            self.cutoff.value(),
            self.resonance.value(),
            self.drive.value(),
        ]
    }

    fn design(&self, values: [f64; 3], rate: SampleRate) -> C::Design {
        self.circuit.design(
            Hz::new(values[0]),
            Resonance::clamped(values[1]),
            Drive::new(values[2]),
            rate,
        )
    }
}

/// Declares the ports of an analog-circuit filter over `map` (the signal, the cutoff, the
/// resonance and the drive control inputs, the output) and returns its processor.
pub(crate) fn declare<F: Float, C: Circuit<F>>(
    map: ChannelMap,
    cells: &AnalogControls,
    circuit: C,
    rate: SampleRate,
) -> (Declaration, Box<dyn Processor<F>>) {
    let mut ports = Ports::new();
    let signal = ports.audio_input(map);
    let aim = Voiced {
        circuit,
        cutoff: Control::declare(
            &mut ports,
            cells.cutoff.clone(),
            Offset::Octaves,
            cutoff_range(rate),
        ),
        resonance: Control::declare(
            &mut ports,
            cells.resonance.clone(),
            Offset::Linear,
            Resonance::MIN..=Resonance::MAX,
        ),
        drive: Control::declare(
            &mut ports,
            cells.drive.clone(),
            Offset::Linear,
            drive_range(),
        ),
    };
    let out = ports.audio_output(map);
    let runner = Runner::new(aim, rate, map.channels(), signal, out);
    ports.set_latency(runner.latency());
    ports.finish(runner)
}
