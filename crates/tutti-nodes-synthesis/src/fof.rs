//! The formant-wave-function synthesiser.

use crate::source::{Generator, SourceProcessor, amplitude_control};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float, PlanesMut};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_synthesis as dsp;
use tutti_dsp_synthesis::{FofControls as Design, MaxGrains};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_param::{Controls, Param};
use tutti_rt_metrics::{Counter, CounterWriter, counter};
use tutti_units::{Amplitude, Hz, Losses, Seconds};

/// What an app reads of an [`Fof`]. A clone reads the same count.
#[derive(Clone, Debug)]
pub struct FofReadings {
    /// The grains that found every place taken and were not started
    /// ([`Losses::refused`]), since the node was built.
    pub losses: Counter<Losses>,
}

/// The cells an app writes to move an [`Fof`], and what it reads of it; clones share
/// both.
#[derive(Clone, Debug, Controls)]
pub struct FofControls {
    /// The pitch: the rate grains start at, clamped to 1 Hz up to half the sample rate. A control
    /// input adds octaves to it, at every frame.
    pub fundamental: Param<Hz>,
    /// The formant's centre, clamped to 1 Hz up to 0.499 of the sample rate. A control input adds
    /// octaves to it.
    pub formant: Param<Hz>,
    /// The formant's bandwidth, clamped to 1 Hz up to half the sample rate. A control input adds
    /// octaves to it.
    pub bandwidth: Param<Hz>,
    /// The time a grain's onset takes, clamped to 0.1 ms up to 1 s. A control input adds seconds
    /// to it.
    pub rise: Param<Seconds>,
    /// How long a grain lasts, clamped to 1 ms up to 10 s. A control input adds seconds to it.
    pub duration: Param<Seconds>,
    /// The level of the sum. A control input adds decibels to it, at every frame.
    pub amplitude: Param<Amplitude>,
    /// What the app reads of the node.
    #[controls(skip)]
    pub readings: FofReadings,
}

/// Formant-wave-function synthesis, over tutti-dsp-synthesis' `Fof`: each period of the pitch a
/// damped sine at the formant starts, and the grains are summed. The sum is not normalised.
///
/// # Ports
///
/// 1. audio inputs 0 to 5: the control inputs of the fundamental (octaves), the formant (octaves),
///    the bandwidth (octaves), the rise (seconds), the duration (seconds) and the amplitude
///    (decibels), mono;
/// 2. audio output 0: the grains, mono.
///
/// The fundamental and amplitude are read at every frame; the others on the
/// [`GRID`](crate::GRID), and they shape the grains that start from then on.
///
/// # Latency, tail and idle
///
/// The latency is none. The node never reports idle.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_synthesis::{Fof, MaxGrains};
/// use tutti_units::Hz;
///
/// let grains = MaxGrains::new(32).unwrap();
/// let (mut voice, controls) = Fof::<f32>::new(grains, Hz::new(110.0), Hz::new(600.0));
/// let (declaration, _processor) = prepare_alone(&mut voice, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 6);
/// assert_eq!(controls.readings.losses.get().refused, 0);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct Fof<F> {
    grains: MaxGrains,
    cells: FofControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Fof<F> {
    /// Grains at `formant` started at `fundamental`, at most `grains` at once, and the cells that
    /// move them: a bandwidth of 80 Hz, a rise of 3 ms, a duration of 20 ms and an amplitude of 1.
    #[must_use]
    pub fn new(grains: MaxGrains, fundamental: Hz, formant: Hz) -> (Self, FofControls) {
        let (_, losses) = counter::<Losses>();
        let controls = FofControls {
            fundamental: Param::new(fundamental),
            formant: Param::new(formant),
            bandwidth: Param::new(Hz::new(80.0)),
            rise: Param::new(Seconds::new(0.003)),
            duration: Param::new(Seconds::new(0.02)),
            amplitude: Param::new(Amplitude::UNITY),
            readings: FofReadings { losses },
        };
        let node = Self {
            grains,
            cells: controls.clone(),
            float: PhantomData,
        };
        (node, controls)
    }
}

/// Why an [`Fof`] or a `Grains` cannot be prepared again.
#[derive(Debug, thiserror::Error)]
#[error("the node's count of dropped grains is already a processor's")]
pub(crate) struct AlreadyPrepared;

impl<F: Float> Node<F> for Fof<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let Some(losses) = self.cells.readings.losses.reopen() else {
            return Err(PrepareError::failed(AlreadyPrepared));
        };
        let mut ports = Ports::new();
        let half = Hz::new(rate.get() / 2.0);
        let mut hz = |cell: &Param<Hz>, high: Hz| {
            Control::declare(
                &mut ports,
                cell.clone(),
                Offset::Octaves,
                Hz::new(1.0)..=high,
            )
        };
        let fundamental = hz(&self.cells.fundamental, half);
        let formant = hz(&self.cells.formant, Hz::new(0.499 * rate.get()));
        let bandwidth = hz(&self.cells.bandwidth, half);
        let mut time = |cell: &Param<Seconds>, low: f64, high: f64| {
            Control::declare(
                &mut ports,
                cell.clone(),
                Offset::Linear,
                Seconds::new(low)..=Seconds::new(high),
            )
        };
        let rise = time(&self.cells.rise, 1e-4, 1.0);
        let duration = time(&self.cells.duration, 1e-3, 10.0);
        let amplitude = amplitude_control(&mut ports, &self.cells.amplitude);
        let out = ports.audio_output(ChannelMap::MONO);
        let values = [
            formant.value(),
            bandwidth.value(),
            rise.value(),
            duration.value(),
        ];
        let processor = SourceProcessor::new(
            Cloud {
                fof: dsp::Fof::new(rate, self.grains, &design(values)),
                fundamental,
                formant,
                bandwidth,
                rise,
                duration,
                amplitude,
                designed: DesignedValues::new(values),
                losses,
                counted: 0,
            },
            out,
        );
        Ok(ports.finish(processor))
    }
}

fn design([formant, bandwidth, rise, duration]: [f64; 4]) -> Design {
    Design {
        formant: Hz::new(formant),
        bandwidth: Hz::new(bandwidth),
        rise: Seconds::new(rise),
        duration: Seconds::new(duration),
    }
}

struct Cloud {
    fof: dsp::Fof,
    fundamental: Control<Hz>,
    formant: Control<Hz>,
    bandwidth: Control<Hz>,
    rise: Control<Seconds>,
    duration: Control<Seconds>,
    amplitude: Control<Amplitude>,
    designed: DesignedValues<4>,
    losses: CounterWriter<Losses>,
    /// The dsp's count of dropped grains as of the last block counted.
    counted: u64,
}

impl<F: Float> Generator<F> for Cloud {
    fn aim(&mut self, inputs: &AudioInputs<'_, '_, F>, frame: usize, _at_once: bool) {
        let values = [
            self.formant.value_at(inputs, frame),
            self.bandwidth.value_at(inputs, frame),
            self.rise.value_at(inputs, frame),
            self.duration.value_at(inputs, frame),
        ];
        if self.designed.update(values) {
            self.fof.retarget(&design(values));
        }
    }

    fn render(
        &mut self,
        inputs: &AudioInputs<'_, '_, F>,
        range: Range<usize>,
        mut out: PlanesMut<'_, F>,
    ) {
        for (frame, sample) in range.zip(out.plane_mut(0)) {
            let fundamental = Hz::new(self.fundamental.value_at(inputs, frame));
            let amplitude = F::from_design(self.amplitude.value_at(inputs, frame));
            *sample = self.fof.tick::<F>(fundamental) * amplitude;
        }
        let refused = self.fof.losses().refused;
        if refused > self.counted {
            self.losses.add(Losses::refused(refused - self.counted));
            self.counted = refused;
        }
    }
}
