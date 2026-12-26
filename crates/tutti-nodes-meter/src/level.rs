//! The peak and RMS level meter.

use crate::reading::{Cells, Parked, Reading, Readout, Writer, cells};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float, Planes};
use tutti_dsp_dynamics::{Detector, MeanSquare, Measure, Peak};
use tutti_dsp_interpolation::Offset;
use tutti_graph_node::{
    AudioInput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports};
use tutti_param::{Controls, Param};
use tutti_rt_slot::SlotReceiver;
use tutti_units::{Amplitude, Ballistics, Db, Frame, SampleRate, Seconds};

/// The frames a smoothing time is read on, counted from frame 0 of the graph's outputs.
const GRID: usize = 16;

/// The longest smoothing time.
pub const MAX_TIME: Seconds = Seconds::new(60.0);

/// What a [`LevelMeter`] reads of the signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Level {
    /// The sample peak: the magnitude of the samples, followed up at once and let go with the
    /// time constant of the control.
    ///
    /// The default time constant, [`PEAK_FALL_TIME`], is a fall of 20 dB in 1.7 s, the return time of
    /// the peak programme meter of IEC 60268-18.
    Peak,
    /// The root of the mean square, smoothed with the time constant of the control both ways.
    ///
    /// The default time constant, [`RMS_TIME`], is the VU meter's: a steady signal reaches 99% of
    /// its power in 300 ms (IEC 60268-17).
    Rms,
}

/// The time constant at which a [`Level::Peak`] reading falls 20 dB in 1.7 s: `1.7 s / ln 10`.
pub const PEAK_FALL_TIME: Seconds = Seconds::new(1.7 / core::f64::consts::LN_10);

/// The time constant at which a [`Level::Rms`] reading of a steady signal reaches 99% of its
/// mean square in 300 ms: `0.3 s / ln 100`.
pub const RMS_TIME: Seconds = Seconds::new(0.3 / (2.0 * core::f64::consts::LN_10));

/// The cell an app writes to move a [`LevelMeter`]; clones share the cell.
///
/// The time is clamped to zero up to [`MAX_TIME`] where the meter reads it, after the control
/// input has moved it; the cell keeps what was written.
#[derive(Clone, Debug, Controls)]
pub struct LevelControls {
    /// The time constant. A control input moves it linearly, in seconds.
    pub time: Param<Seconds>,
    /// What the app reads of the meter.
    #[controls(skip)]
    pub readings: LevelReadings,
}

/// The readings a [`LevelMeter`] writes, one per channel; clones read the same cells.
#[derive(Clone, Debug)]
pub struct LevelReadings {
    channels: Box<[Readout<Db>]>,
}

impl LevelReadings {
    /// The reading of channel `channel` in dB relative to full scale: the level at the end of the
    /// last block the meter ran, stamped with that frame. `None` for a channel the meter lacks.
    #[must_use]
    pub fn channel(&self, channel: usize) -> Option<Reading<Db>> {
        self.channels.get(channel).map(Readout::get)
    }

    /// The channels that are read.
    #[must_use]
    pub fn channels(&self) -> usize {
        self.channels.len()
    }
}

/// A peak or RMS level meter of every channel of a signal, with no output: it reads and publishes.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new);
/// 2. audio input 1: the time control input, mono, an offset in seconds.
///
/// The meter has no audio output. The graph runs a node with no outputs every block, and a source
/// reaches any number of sinks, so a meter is wired beside the path it measures and costs it
/// nothing; a pass-through would only copy the signal. A control input left unwired reads silence,
/// which moves nothing.
///
/// # Readings
///
/// [`LevelReadings`] holds one [`Readout`] for each channel, written once per block with the level in
/// dB relative to full scale and the output frame at the end of the block. A [`Level::Peak`]
/// reading is the highest level the follower had within the block, so a peak shorter than the
/// block shows; a [`Level::Rms`] reading is the level at the end of it. Silence reads `-inf`.
/// A sample that is NaN or infinite leaves the level where it was.
///
/// # Controls
///
/// The time constant is read at every frame that is a multiple of 16 (counted from frame 0 of
/// the graph's outputs) and the followers are retargeted when it moved, so the level the followers
/// are at in a frame does not depend on where the blocks were cut: an RMS reading at a frame is the
/// same bits at every cut. A peak reading is the highest level within its block, so it depends on the
/// block that ends there.
///
/// # Latency and idle
///
/// A meter has no latency, since nothing comes out of it. It never reports idle: its reading is
/// stamped with the frame of each block, and the stamp is how a reader tells a quiet signal from
/// a stalled graph, which a skipped node would leave looking alike; and the followers cost one
/// multiply per sample.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_meter::{Level, LevelMeter};
///
/// let (mut meter, controls) = LevelMeter::<f32>::new(ChannelMap::STEREO, Level::Rms);
/// let (declaration, _processor) = prepare_alone(&mut meter, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// assert!(declaration.audio_outputs().is_empty());
/// assert_eq!(controls.readings.channels(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct LevelMeter<F> {
    map: ChannelMap,
    level: Level,
    time: Param<Seconds>,
    writers: Parked<Box<[Writer<Db>]>>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> LevelMeter<F> {
    /// A meter of `level` over `map`, with the default time constant of the level, and the cell
    /// that moves it, with the readings it writes in [`readings`](LevelControls::readings).
    #[must_use]
    pub fn new(map: ChannelMap, level: Level) -> (Self, LevelControls) {
        let Cells { writers, readouts } = cells(map.channels().count());
        let controls = LevelControls {
            time: Param::new(match level {
                Level::Peak => PEAK_FALL_TIME,
                Level::Rms => RMS_TIME,
            }),
            readings: LevelReadings { channels: readouts },
        };
        let node = Self {
            map,
            level,
            time: controls.time.clone(),
            writers: Parked::new(writers),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for LevelMeter<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signal = ports.audio_input(self.map);
        let time = Control::declare(
            &mut ports,
            self.time.clone(),
            Offset::Linear,
            Seconds::ZERO..=MAX_TIME,
        );
        let rate = cx.config().sample_rate();
        let width = self.map.channels().count();
        let bank = match self.level {
            Level::Peak => Bank::Peak(detectors(width, times(self.level, time.value()), rate)),
            Level::Rms => Bank::Rms(detectors(width, times(self.level, time.value()), rate)),
        };
        let writers = self.writers.lend()?;
        let processor = LevelProcessor {
            signal,
            designed: DesignedValues::new([time.value()]),
            time,
            level: self.level,
            rate,
            bank,
            highest: vec![F::ZERO; width].into_boxed_slice(),
            writers,
        };
        Ok(ports.finish(processor))
    }
}

/// The ballistics of a meter of `level` with time constant `time`.
fn times(level: Level, time: f64) -> Ballistics {
    let time = Seconds::new(time);
    match level {
        Level::Peak => Ballistics::clamped(Seconds::ZERO, time),
        Level::Rms => Ballistics::clamped(time, time),
    }
}

fn detectors<F: Float, M: Measure>(
    width: usize,
    times: Ballistics,
    rate: SampleRate,
) -> Box<[Detector<F, M>]> {
    (0..width).map(|_| Detector::new(times, rate)).collect()
}

/// The detectors of the channels, of the measure the level asks for.
enum Bank<F: Float> {
    Peak(Box<[Detector<F, Peak>]>),
    Rms(Box<[Detector<F, MeanSquare>]>),
}

impl<F: Float> Bank<F> {
    fn retarget(&mut self, times: Ballistics, rate: SampleRate) {
        match self {
            Self::Peak(bank) => bank.iter_mut().for_each(|d| d.retarget(times, rate)),
            Self::Rms(bank) => bank.iter_mut().for_each(|d| d.retarget(times, rate)),
        }
    }

    /// Follows `range` of every channel of `signal`; `highest` keeps the highest level of each.
    fn follow(&mut self, signal: &Planes<'_, F>, range: Range<usize>, highest: &mut [F]) {
        fn follow_bank<F: Float, M: Measure>(
            bank: &mut [Detector<F, M>],
            signal: &Planes<'_, F>,
            range: Range<usize>,
            highest: &mut [F],
        ) {
            for (c, (detector, highest)) in bank.iter_mut().zip(highest).enumerate() {
                for &x in &signal.plane(c)[range.clone()] {
                    let level = detector.step(x);
                    if level > *highest {
                        *highest = level;
                    }
                }
            }
        }
        match self {
            Self::Peak(bank) => follow_bank(bank, signal, range, highest),
            Self::Rms(bank) => follow_bank(bank, signal, range, highest),
        }
    }

    /// The level of channel `c` as the meter reads it: the highest of the block for a peak, the
    /// current one for an RMS.
    fn reading(&self, c: usize, highest: F) -> f64 {
        match self {
            Self::Peak(_) => highest.into(),
            Self::Rms(bank) => bank[c].rms().into(),
        }
    }

    /// Starts the block's highest level at the level the followers are at.
    fn start_block(&self, highest: &mut [F]) {
        match self {
            Self::Peak(bank) => highest
                .iter_mut()
                .zip(bank)
                .for_each(|(h, d)| *h = d.level()),
            Self::Rms(_) => highest.fill(F::ZERO),
        }
    }
}

struct LevelProcessor<F: Float> {
    signal: AudioInput,
    time: Control<Seconds>,
    designed: DesignedValues<1>,
    level: Level,
    rate: SampleRate,
    bank: Bank<F>,
    highest: Box<[F]>,
    writers: SlotReceiver<Box<[Writer<Db>]>>,
}

impl<F: Float> Processor<F> for LevelProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let Some(writers) = self.writers.receive(|_| {}, |_, _| {}) else {
            return;
        };
        let frames = io.block_frames();
        let first = io.output_frame();
        let end = Frame::new(first.get().saturating_add(frames.get() as u64));
        let (inputs, _) = io.audio();
        let signal = inputs.get(self.signal);
        self.bank.start_block(&mut self.highest);
        for cell in Grid::new(GRID).cells(first, frames) {
            if cell.on_grid {
                let time = self.time.value_at(&inputs, cell.range.start);
                if self.designed.update([time]) {
                    self.bank.retarget(times(self.level, time), self.rate);
                }
            }
            self.bank.follow(&signal, cell.range, &mut self.highest);
        }
        for (c, writer) in writers.iter_mut().enumerate() {
            let amplitude = Amplitude::clamped(self.bank.reading(c, self.highest[c]));
            writer.set(Reading::new(end, Some(Db::from_amplitude(amplitude))));
        }
    }
}
