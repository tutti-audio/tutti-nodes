//! The granular player.

use crate::fof::AlreadyPrepared;
use crate::source::{Generator, SourceProcessor};
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float, PlanesMut};
use tutti_dsp_synthesis::{GrainSettings, GrainSource, Granular, MaxGrains};
use tutti_graph_controls::{Control, LinearLaw, OctaveLaw, Ports};
use tutti_graph_node::{AudioInputs, Declaration, Node, PrepareContext, PrepareError, Processor};
use tutti_param::{Controls, Param};
use tutti_rt_metrics::{Counter, CounterWriter, counter};
use tutti_units::{Cents, Hz, Losses, Normalized, Seconds};

/// The lowest density that can be asked for.
const LOWEST_DENSITY: Hz = Hz::new(0.01);

/// What a [`Grains`] node reports. Clones read the same count.
#[derive(Clone, Debug)]
pub struct GrainReadings {
    /// The grains that were not started because too many were already sounding.
    ///
    /// It counts since the node was made, in `refused`.
    pub losses: Counter<Losses>,
}

/// The knobs of a [`Grains`] node, and what it reports.
///
/// Clones are the same knobs and count, so any thread can have them.
#[derive(Clone, Debug, Controls)]
pub struct GrainControls {
    /// The number of grains started each second, from 0.01 to the sample rate.
    ///
    /// A control input moves it in octaves.
    pub density: Param<Hz>,
    /// How long a grain lasts, from 0 to 10 s. A control input adds seconds.
    pub length: Param<Seconds>,
    /// Where in the recording a grain starts: 0 is its beginning, 1 its end. A control input adds
    /// to it.
    pub position: Param<Normalized>,
    /// How far a grain is raised or lowered, in cents (hundredths of a semitone).
    ///
    /// It is kept within two octaves either way. A control input adds cents.
    pub pitch: Param<Cents>,
    /// How much the grains' starting places are scattered at random, from 0 to 1. A control input
    /// adds to it.
    pub position_jitter: Param<Normalized>,
    /// How much the grains' starting times are scattered at random, from 0 to 1. A control input
    /// adds to it.
    pub timing_jitter: Param<Normalized>,
    /// What the node reports.
    #[controls(skip)]
    pub readings: GrainReadings,
}

/// A cloud of tiny pieces, called *grains*, cut from a recording.
///
/// Each grain fades in and out (under a *Hann window*, a smooth bell shape). Many of them
/// overlapped make a texture: a frozen note, a stretched voice, a shimmer. The knobs say how often
/// they start, how long they last, where in the recording they come from and at what pitch.
///
/// The scatter is random but repeatable: the *seed* given to [`new`](Self::new) picks it.
///
/// # Examples
///
/// A grain of a constant recording is the bell shape itself, at full height in its middle:
///
/// ```
/// use std::sync::Arc;
/// use tutti_buffers::{ChannelMap, PlanesBuf};
/// use tutti_nodes_synthesis::{GrainSource, Grains, MaxGrains};
/// use tutti_units::{Hz, SampleRate, Seconds};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let recording = Arc::new(PlanesBuf::from_mono(&[1.0_f32; 48_000]));
/// let source = GrainSource::new(recording, SampleRate::HZ_48000);
/// let (mut cloud, _knobs) = Grains::new(
///     ChannelMap::MONO,
///     source,
///     MaxGrains::new(64).unwrap(),
///     7,                  // the seed
///     Hz::new(20.0),      // grains a second
///     Seconds::new(0.01), // each 480 samples long
/// );
///
/// let mut rig = NodeRig::prepare(&mut cloud, RenderConfig::default())?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(480), start)?;
///
/// assert!((rig.audio_output(out).plane(0)[240] - 1.0).abs() < 0.01);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the density control input, mono: octaves |
/// | audio input 1 | the length control input, mono: seconds |
/// | audio input 2 | the position control input, mono: added |
/// | audio input 3 | the pitch control input, mono: cents |
/// | audio input 4 | the position jitter control input, mono: added |
/// | audio input 5 | the timing jitter control input, mono: added |
/// | audio output 0 | the grains, with the channels given to [`new`](Self::new) |
///
/// The knobs and inputs are read every [`GRID`](crate::GRID) samples and shape the grains that
/// start from then on.
///
/// # Latency, tail and idle
///
/// There is no latency. The node never rests.
///
/// # Preparing again
///
/// Preparing the node again starts the same scatter from the beginning. It fails while the
/// processor from the last time still exists, as the count of dropped grains has one writer.
#[derive(Debug)]
pub struct Grains<F: Float> {
    map: ChannelMap,
    source: GrainSource<F>,
    grains: MaxGrains,
    seed: u64,
    cells: GrainControls,
}

impl<F: Float> Grains<F> {
    /// Creates a player of grains of `source`, and the knobs that move it.
    ///
    /// At most `grains` sound at once. They start at the beginning of the recording, at its own
    /// pitch and with no scatter. See [`Grains`] for an example.
    #[must_use]
    pub fn new(
        map: ChannelMap,
        source: GrainSource<F>,
        grains: MaxGrains,
        seed: u64,
        density: Hz,
        length: Seconds,
    ) -> (Self, GrainControls) {
        let (_, losses) = counter::<Losses>();
        let controls = GrainControls {
            density: Param::new(density),
            length: Param::new(length),
            position: Param::new(Normalized::MIN),
            pitch: Param::new(Cents::new(0.0)),
            position_jitter: Param::new(Normalized::MIN),
            timing_jitter: Param::new(Normalized::MIN),
            readings: GrainReadings { losses },
        };
        let node = Self {
            map,
            source,
            grains,
            seed,
            cells: controls.clone(),
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for Grains<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let Some(losses) = self.cells.readings.losses.reopen() else {
            return Err(PrepareError::failed(AlreadyPrepared));
        };
        // The density runs from the lowest one up to a grain on every frame.
        if rate.get() < LOWEST_DENSITY.get() {
            return Err(PrepareError::failed(
                "the sample rate is too low for the density of grains",
            ));
        }
        let mut ports = Ports::new();
        let density = Control::declare(
            &mut ports,
            self.cells.density.clone(),
            OctaveLaw,
            LOWEST_DENSITY..=Hz::new(rate.get()),
        );
        let length = Control::declare(
            &mut ports,
            self.cells.length.clone(),
            LinearLaw,
            Seconds::ZERO..=Seconds::new(10.0),
        );
        let share = |ports: &mut Ports, cell: &Param<Normalized>| {
            Control::declare(
                ports,
                cell.clone(),
                LinearLaw,
                Normalized::MIN..=Normalized::MAX,
            )
        };
        let position = share(&mut ports, &self.cells.position);
        let pitch = Control::declare(
            &mut ports,
            self.cells.pitch.clone(),
            LinearLaw,
            Cents::new(-2_400.0)..=Cents::new(2_400.0),
        );
        let position_jitter = share(&mut ports, &self.cells.position_jitter);
        let timing_jitter = share(&mut ports, &self.cells.timing_jitter);
        let out = ports.audio_output(self.map);
        let processor = SourceProcessor::new(
            Scatter {
                granular: Granular::new(self.source.clone(), rate, self.grains, self.seed),
                settings: GrainSettings::new(
                    Hz::new(density.value()),
                    Seconds::new(length.value()),
                ),
                density,
                length,
                position,
                pitch,
                position_jitter,
                timing_jitter,
                losses,
                counted: 0,
            },
            out,
        );
        Ok(ports.finish(processor))
    }
}

struct Scatter<F: Float> {
    granular: Granular<F>,
    /// The settings as of the last point of the grid.
    settings: GrainSettings,
    density: Control<Hz>,
    length: Control<Seconds>,
    position: Control<Normalized>,
    pitch: Control<Cents>,
    position_jitter: Control<Normalized>,
    timing_jitter: Control<Normalized>,
    losses: CounterWriter<Losses>,
    /// The dsp's count of dropped grains as of the last block counted.
    counted: u64,
}

impl<F: Float> Generator<F> for Scatter<F> {
    fn aim(&mut self, inputs: &AudioInputs<'_, '_, F>, frame: usize, _at_once: bool) {
        self.settings = GrainSettings {
            density: Hz::new(self.density.value_at(inputs, frame)),
            length: Seconds::new(self.length.value_at(inputs, frame)),
            position: Normalized::clamped(self.position.value_at(inputs, frame)),
            pitch: Cents::new(self.pitch.value_at(inputs, frame)),
            position_jitter: Normalized::clamped(self.position_jitter.value_at(inputs, frame)),
            timing_jitter: Normalized::clamped(self.timing_jitter.value_at(inputs, frame)),
        };
    }

    fn render(
        &mut self,
        _inputs: &AudioInputs<'_, '_, F>,
        _range: Range<usize>,
        mut out: PlanesMut<'_, F>,
    ) {
        self.granular.process(&self.settings, &mut out);
        let refused = self.granular.losses().refused;
        if refused > self.counted {
            self.losses.add(Losses::refused(refused - self.counted));
            self.counted = refused;
        }
    }
}
