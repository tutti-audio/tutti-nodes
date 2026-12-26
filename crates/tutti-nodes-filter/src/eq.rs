//! What the three-control equalizer bands share: the cells, the ports and the aim.

use crate::design::cutoff_range;
use crate::runner::{Aim, Engine, Runner};
use core::ops::RangeInclusive;
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_section::Svf;
use tutti_graph_node::{AudioInputs, Declaration, Processor};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_units::{Db, Hz, Q, SampleRate};

/// The cells an app writes to move an [`EqBand`](crate::EqBand) or a [`Bell`](crate::Bell);
/// clones share the cells.
///
/// The frequency is clamped to [`MIN_CUTOFF`](crate::MIN_CUTOFF) up to 0.499 of the sample rate,
/// the quality factor to `Svf::MIN_Q` up to `Svf::MAX_Q` (0.01 to 1000) and the gain to the range
/// the node documents, where the band reads them, after the control input has moved them; a cell
/// keeps what was written.
#[derive(Clone, Debug, Controls)]
pub struct EqControls {
    /// The centre of a bell, the corner of a shelf. A control input moves it in octaves.
    pub frequency: Param<Hz>,
    /// The quality factor. A control input moves it linearly.
    pub q: Param<Q>,
    /// The gain at the centre of a bell, the gain of the shelved end. A control input moves it
    /// linearly, in decibels.
    pub gain: Param<Db>,
}

impl EqControls {
    /// The cells at `frequency`, `q` and `gain`.
    pub(crate) fn new(frequency: Hz, q: Q, gain: Db) -> Self {
        Self {
            frequency: Param::new(frequency),
            q: Param::new(q),
            gain: Param::new(gain),
        }
    }
}

/// A band's design from the three controls.
pub(crate) trait Band<F: Float>: Send + 'static {
    /// What the engine runs: one section or a series of them.
    type Design: Send;

    /// The dsp processor.
    type Engine: Engine<F, Design = Self::Design>;

    /// The engine over `width` channels, at `initial`.
    fn engine(&self, initial: &Self::Design, width: ChannelCount) -> Self::Engine;

    /// The design, with the centre, the quality factor and the gain moved into the dsp's ranges.
    fn design(&self, frequency: Hz, q: Q, gain: Db, rate: SampleRate) -> Self::Design;

    /// Writes [`design`](Self::design) over `into`, on the audio thread. A band whose design
    /// owns memory writes into it here and allocates nothing.
    fn redesign(&self, frequency: Hz, q: Q, gain: Db, rate: SampleRate, into: &mut Self::Design) {
        *into = self.design(frequency, q, gain, rate);
    }
}

struct Voiced<B> {
    band: B,
    frequency: Control<Hz>,
    q: Control<Q>,
    gain: Control<Db>,
}

impl<F: Float, B: Band<F>> Aim<F, 3> for Voiced<B> {
    type Design = B::Design;
    type Engine = B::Engine;

    fn engine(&self, initial: &B::Design, width: ChannelCount) -> B::Engine {
        self.band.engine(initial, width)
    }

    fn is_silent(&self, inputs: &AudioInputs<'_, '_, F>) -> bool {
        self.frequency.is_silent(inputs) && self.q.is_silent(inputs) && self.gain.is_silent(inputs)
    }

    fn values_at(&self, inputs: &AudioInputs<'_, '_, F>, frame: usize) -> [f64; 3] {
        [
            self.frequency.value_at(inputs, frame),
            self.q.value_at(inputs, frame),
            self.gain.value_at(inputs, frame),
        ]
    }

    fn values(&self) -> [f64; 3] {
        [self.frequency.value(), self.q.value(), self.gain.value()]
    }

    fn design(&self, values: [f64; 3], rate: SampleRate) -> B::Design {
        self.band.design(
            Hz::new(values[0]),
            Q::clamped(values[1]),
            Db::new(values[2]),
            rate,
        )
    }

    fn redesign(&self, values: [f64; 3], rate: SampleRate, into: &mut B::Design) {
        self.band.redesign(
            Hz::new(values[0]),
            Q::clamped(values[1]),
            Db::new(values[2]),
            rate,
            into,
        );
    }
}

/// Declares the ports of a band over `map` (the signal, the frequency, the quality factor and the
/// gain control inputs, the output) with the gain limited to `gain`, and returns its processor.
pub(crate) fn declare<F: Float, B: Band<F>>(
    map: ChannelMap,
    cells: &EqControls,
    gain: RangeInclusive<Db>,
    band: B,
    rate: SampleRate,
) -> (Declaration, Box<dyn Processor<F>>) {
    let mut ports = Ports::new();
    let signal = ports.audio_input(map);
    let aim = Voiced {
        band,
        frequency: Control::declare(
            &mut ports,
            cells.frequency.clone(),
            Offset::Octaves,
            cutoff_range(rate),
        ),
        q: Control::declare(
            &mut ports,
            cells.q.clone(),
            Offset::Linear,
            Svf::<f64>::MIN_Q..=Svf::<f64>::MAX_Q,
        ),
        gain: Control::declare(&mut ports, cells.gain.clone(), Offset::Linear, gain),
    };
    let out = ports.audio_output(map);
    let runner = Runner::new(aim, rate, map.channels(), signal, out);
    ports.set_latency(runner.latency());
    ports.finish(runner)
}
