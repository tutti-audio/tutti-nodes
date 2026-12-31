//! The formant-wave-function synthesiser.

use crate::source::{Generator, SourceProcessor, amplitude_control};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float, PlanesMut};
use tutti_dsp_synthesis as dsp;
use tutti_dsp_synthesis::{FofControls as Design, MaxGrains};
use tutti_graph_controls::{Control, DesignedValues, LinearLaw, OctaveLaw, Ports};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_rt_metrics::{Counter, CounterWriter, counter};
use tutti_units::{Amplitude, Hz, Losses, Seconds};

/// What a [`Fof`] node reports. Clones read the same count.
#[derive(Clone, Debug)]
pub struct FofReadings {
    /// The bursts that were not started because too many were already sounding.
    ///
    /// It counts since the node was made, in `refused`.
    pub losses: Counter<Losses>,
}

/// The knobs of an [`Fof`] node, and what it reports.
///
/// Clones are the same knobs and count, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct FofControls {
    /// The pitch, in hertz: how often a new burst starts.
    ///
    /// It is kept from 1 Hz to half the sample rate. A control input moves it in octaves, at every
    /// sample.
    pub fundamental: Param<Hz>,
    /// The centre of the *formant*, the strong band of frequencies that gives the tone its vowel.
    ///
    /// It is kept from 1 Hz to 0.499 of the sample rate. A control input moves it in octaves.
    pub formant: Param<Hz>,
    /// How wide the formant is, in hertz. A wider one dies away faster.
    ///
    /// It is kept from 1 Hz to half the sample rate. A control input moves it in octaves.
    pub bandwidth: Param<Hz>,
    /// The time a burst takes to reach full strength, from 0.1 ms to 1 s. A control input adds
    /// seconds.
    pub rise: Param<Seconds>,
    /// How long a burst lasts, from 1 ms to 10 s. A control input adds seconds.
    pub duration: Param<Seconds>,
    /// The level of the sum of the bursts. A control input adds decibels, at every sample.
    ///
    /// The node limits it to [`MAX_AMPLITUDE`](crate::MAX_AMPLITUDE).
    pub amplitude: Param<Amplitude>,
    /// What the node reports.
    #[controls(skip)]
    pub readings: FofReadings,
}

/// A singing tone made of overlapping bursts, by the method called *FOF*.
///
/// Each cycle of the pitch starts a short sine at the formant that dies away. The bursts are added
/// together, and the sum is not scaled down, so overlapping ones can pass full scale.
///
/// It starts with a bandwidth of 80 Hz, a rise of 3 ms, a duration of 20 ms and an amplitude of 1.
///
/// # Examples
///
/// With room for only one burst, a new one that arrives while it sounds is dropped and counted:
///
/// ```
/// use tutti_nodes_synthesis::{Fof, MaxGrains};
/// use tutti_units::Hz;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let one = MaxGrains::new(1).unwrap();
/// let (mut voice, knobs) = Fof::<f32>::new(one, Hz::new(1_000.0), Hz::new(600.0));
///
/// let mut rig = NodeRig::prepare(&mut voice, RenderConfig::default())?;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(480), start)?; // ten cycles of 48 samples, each burst 20 ms long
///
/// assert_eq!(knobs.readings.losses.get().refused, 9);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the fundamental control input, mono: octaves |
/// | audio input 1 | the formant control input, mono: octaves |
/// | audio input 2 | the bandwidth control input, mono: octaves |
/// | audio input 3 | the rise control input, mono: seconds |
/// | audio input 4 | the duration control input, mono: seconds |
/// | audio input 5 | the amplitude control input, mono: decibels |
/// | audio output 0 | the bursts, mono |
///
/// The fundamental and amplitude are read at every sample. The others are read every
/// [`GRID`](crate::GRID) samples and shape the bursts that start from then on.
///
/// # Latency, tail and idle
///
/// There is no latency. The node never rests.
///
/// # Preparing again
///
/// The count of dropped bursts has one writer. Preparing the node again, as after a change of
/// sample rate, fails while the processor from the last time still exists.
#[derive(Debug)]
pub struct Fof<F> {
    grains: MaxGrains,
    cells: FofControls,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> Fof<F> {
    /// Creates a node that sounds at most `grains` bursts at once, and its knobs.
    ///
    /// See [`Fof`] for an example.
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
            // At a tiny rate the top is under 1 Hz, and the range is the top alone.
            let low = Hz::new(high.get().min(1.0));
            Control::declare(&mut ports, cell.clone(), OctaveLaw, low..=high)
        };
        let fundamental = hz(&self.cells.fundamental, half);
        let formant = hz(&self.cells.formant, Hz::new(0.499 * rate.get()));
        let bandwidth = hz(&self.cells.bandwidth, half);
        let mut time = |cell: &Param<Seconds>, low: f64, high: f64| {
            Control::declare(
                &mut ports,
                cell.clone(),
                LinearLaw,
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
