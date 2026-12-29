//! The peak and RMS level meter.

use crate::reading::{Cells, Parked, Reading, Readout, Writer, cells};
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float, Planes};
use tutti_dsp_dynamics::{Detector, MeanSquare, Measure, Peak};
use tutti_dsp_interpolation::Offset;
use tutti_graph_controls::{Control, DesignedValues, Grid, Ports};
use tutti_graph_node::{
    AudioInput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_rt_slot::SlotReceiver;
use tutti_units::{Amplitude, Ballistics, Db, Frame, SampleRate, Seconds};

/// The frames a smoothing time is read on, counted from frame 0 of the graph's outputs.
const GRID: usize = 16;

/// The longest smoothing time of a meter, one minute.
pub const MAX_TIME: Seconds = Seconds::new(60.0);

/// Which level a [`LevelMeter`] measures: the peak or the RMS.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Level {
    /// The size of the largest samples.
    ///
    /// The reading rises at once and then falls slowly. With the default time,
    /// [`PEAK_FALL_TIME`], it falls by 20 dB in 1.7 s, as the peak programme meter of IEC 60268-18
    /// does.
    Peak,
    /// The *root mean square*: the average strength of the signal.
    ///
    /// The reading rises and falls slowly. With the default time, [`RMS_TIME`], the reading of a
    /// steady signal reaches 99% of its level in 300 ms, the rise time of a VU meter
    /// (IEC 60268-17).
    Rms,
}

/// The default time of a [`Level::Peak`] meter: a fall of 20 dB in 1.7 s.
///
/// It is a *time constant*, `1.7 s / ln 10`, about 0.74 s: the time in which the level falls to
/// 37% of itself.
pub const PEAK_FALL_TIME: Seconds = Seconds::new(1.7 / core::f64::consts::LN_10);

/// The default time of a [`Level::Rms`] meter: 99% of a steady signal's level in 300 ms.
///
/// It is the *time constant* of the mean square, whose root is the reading:
/// `0.3 s / -ln(1 - 0.99^2)`, about 77 ms.
// The divisor is `-ln(1 - 0.99^2)`, which no `const` can work out.
pub const RMS_TIME: Seconds = Seconds::new(0.3 / 3.917_035_547_251_688_7);

/// The knob and the readings of a [`LevelMeter`].
///
/// Keep it when the node goes into the graph. Clones are the same knob and the same readings.
///
/// The node limits the time to 0 up to [`MAX_TIME`] when it reads it, and takes NaN as 0. The
/// knob keeps what you wrote.
#[derive(Clone, Debug, Controls)]
pub struct LevelControls {
    /// The smoothing time constant.
    ///
    /// For a peak meter it is how slowly the reading falls. For an RMS meter it is how slowly it
    /// rises and falls.
    pub time: Param<Seconds>,
    /// What the meter measured. See [Reading a meter](crate#reading-a-meter).
    #[controls(skip)]
    pub readings: LevelReadings,
}

/// The readings of a [`LevelMeter`], one for each channel.
///
/// Clones read the same meter.
#[derive(Clone, Debug)]
pub struct LevelReadings {
    channels: Box<[Readout<Db>]>,
}

impl LevelReadings {
    /// Returns the latest reading of `channel`, or `None` if the meter has no such channel.
    ///
    /// The value is in dB relative to full scale, so 0 dB is full scale and silence is `-inf`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_meter::{Level, LevelMeter};
    ///
    /// let (_node, controls) = LevelMeter::<f32>::new(ChannelMap::STEREO, Level::Peak);
    ///
    /// // The right channel, before the node has run: there, but with no value yet.
    /// assert_eq!(controls.readings.channel(1).unwrap().value(), None);
    /// // A stereo meter has no third channel.
    /// assert_eq!(controls.readings.channel(2), None);
    /// ```
    #[must_use]
    pub fn channel(&self, channel: usize) -> Option<Reading<Db>> {
        self.channels.get(channel).map(Readout::get)
    }

    /// Returns the number of channels measured.
    #[must_use]
    pub fn channels(&self) -> usize {
        self.channels.len()
    }
}

/// A level meter: the peak or the RMS of each channel of a signal.
///
/// Choose [`Level::Peak`] to see whether a signal is near full scale, and [`Level::Rms`] for how
/// strong it is on average. For loudness as a listener hears it, use
/// [`LoudnessMeter`](crate::LoudnessMeter).
///
/// A peak reading is the highest level reached within the last block, so a short peak still
/// shows. An RMS reading is the level at the end of the block. A NaN or an infinite sample leaves
/// the level where it was.
///
/// # Block length
///
/// The graph computes the sound in blocks. Their length does not change an RMS reading at a given
/// frame. A peak reading covers its own block, so it depends on where that block began.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
/// | audio input 1 | the time control input, mono: seconds to add to the time |
///
/// It has no audio output.
///
/// # Latency, tail and idle
///
/// A meter adds no latency and has no tail, since nothing comes out of it. It never rests.
///
/// # Examples
///
/// A sine wave at full scale has an RMS level of -3 dB, here measured by running the node alone,
/// without a graph:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_meter::{Level, LevelMeter};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut meter, controls) = LevelMeter::<f32>::new(ChannelMap::MONO, Level::Rms);
///
/// let mut rig = NodeRig::prepare(&mut meter, RenderConfig::default())?;
/// let [signal, _time] = rig.declaration().audio_inputs().indices()?;
///
/// // One second of a 1000 Hz sine at 48 kHz, in blocks of 480 samples.
/// for block in 0..100u32 {
///     for (i, x) in rig.audio_input_mut(signal).plane_mut(0).iter_mut().take(480).enumerate() {
///         let n = block * 480 + i as u32;
///         *x = (std::f32::consts::TAU * 1000.0 * n as f32 / 48_000.0).sin();
///     }
/// #     let start = OutputFrame::new(
/// #         Frame::new(u64::from(block) * 480),
/// #         Alignment::ZERO,
/// #         Arrival::ZERO,
/// #     );
///     rig.run(Samples::new(480), start)?;
/// }
///
/// let level = controls.readings.channel(0).unwrap().value().unwrap();
/// assert!((level.get() + 3.01).abs() < 0.05);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// The [crate page](crate#examples) has a peak meter in a graph.
#[derive(Debug)]
pub struct LevelMeter<F> {
    map: ChannelMap,
    level: Level,
    time: Param<Seconds>,
    writers: Parked<Box<[Writer<Db>]>>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> LevelMeter<F> {
    /// Creates a meter for a signal with the channels of `map`, and its knob and readings.
    ///
    /// The time starts at [`PEAK_FALL_TIME`] or [`RMS_TIME`], by `level`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_meter::{Level, LevelMeter, PEAK_FALL_TIME};
    /// use tutti_units::Seconds;
    ///
    /// let (_node, controls) = LevelMeter::<f32>::new(ChannelMap::STEREO, Level::Peak);
    /// assert_eq!(controls.readings.channels(), 2);
    /// assert_eq!(controls.time.load(), PEAK_FALL_TIME);
    ///
    /// // A peak that falls faster.
    /// controls.time.store(Seconds::new(0.2));
    /// ```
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
