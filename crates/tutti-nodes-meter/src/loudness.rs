//! The loudness meter of ITU-R BS.1770.

use crate::reading::{Cells, Parked, Reading, Readout, Reset, Writer, cell, cells};
use core::marker::PhantomData;
use tutti_buffers::{ChannelIndex, ChannelMap, Float};
use tutti_dsp_dynamics::{
    ChannelWeightError, ChannelWeights, LoudnessMeter as Dsp, TruePeakMeter as TruePeakDsp,
    channel_weights,
};
use tutti_graph_node::{
    AudioInput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::Controls;
use tutti_rt_slot::SlotReceiver;
use tutti_units::{Db, Frame, Seconds};

/// The reset and the readings of a [`LoudnessMeter`].
///
/// Keep it when the node goes into the graph. Clones are the same meter.
#[derive(Clone, Debug, Controls)]
pub struct LoudnessControls {
    /// Starts the measurement again, as at the beginning of a new song.
    #[controls(skip)]
    pub reset: Reset,
    /// What the meter measured.
    #[controls(skip)]
    pub readings: LoudnessReadings,
}

/// The readings of a [`LoudnessMeter`].
///
/// A loudness is in LUFS (also written LKFS), where -23 LUFS is the level European broadcasters
/// aim at. The loudness range is in LU, a difference in loudness. Both come as a [`Db`].
///
/// Each value is `None` until there is something to report. Clones read the same meter.
#[derive(Clone, Debug)]
pub struct LoudnessReadings {
    /// The loudness of the last 400 ms.
    ///
    /// `None` for the first 400 ms, then `-inf` for silence.
    pub momentary: Readout<Db>,
    /// The loudness of the last 3 s.
    ///
    /// `None` for the first 3 s, then `-inf` for silence.
    pub short_term: Readout<Db>,
    /// The loudness of the whole programme so far, since the start or the last reset.
    ///
    /// This is the figure a delivery specification asks for. Quiet stretches are left out of it,
    /// and it is `None` while nothing has been louder than -70 LUFS. It is written once per second.
    pub integrated: Readout<Db>,
    /// The *loudness range* of the programme so far: how much its loudness varies, in LU.
    ///
    /// It is `None` until 3 s of sound louder than -70 LUFS. It is written once per second.
    pub range: Readout<Db>,
    true_peaks: Box<[Readout<Db>]>,
}

impl LoudnessReadings {
    /// Returns the highest *true peak* of `channel` since the start or the last reset.
    ///
    /// `None` if the meter has no such channel. The value is in dB TP (decibels relative to full
    /// scale, peaks between samples included), and `-inf` for silence. Every channel has one, the
    /// low-frequency effects channel too.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_meter::LoudnessMeter;
    ///
    /// let (_node, controls) = LoudnessMeter::<f32>::new(ChannelMap::STEREO)?;
    /// assert!(controls.readings.true_peak(1).is_some());
    /// assert!(controls.readings.true_peak(2).is_none());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn true_peak(&self, channel: usize) -> Option<Reading<Db>> {
        self.true_peaks.get(channel).map(Readout::get)
    }

    /// Returns the number of channels that have a true peak.
    #[must_use]
    pub fn channels(&self) -> usize {
        self.true_peaks.len()
    }
}

/// A loudness meter: how loud a programme sounds, in LUFS.
///
/// Broadcasters and streaming services give their delivery levels in this unit. Unlike a level
/// meter it weighs low and high frequencies as the ear does, and it adds up all the channels into
/// one figure. It also reads the true peak of each channel.
///
/// For a plain level of each channel, use [`LevelMeter`](crate::LevelMeter).
///
/// The channels must be the speakers of a known layout, such as mono, stereo or 5.1, because a
/// speaker's place sets its weight.
///
/// The true peaks are of the signal as it comes in, before any weighting.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
///
/// It has no audio output and no control input.
///
/// # Latency, tail and idle
///
/// A meter adds no latency and has no tail. It never rests, so silence counts as time passing.
///
/// The momentary and short-term loudness and the true peaks are written every block. The
/// integrated loudness and the range are written by each block that reaches a new second, and by
/// the block that takes a reset.
///
/// # Examples
///
/// The test signal of BS.1770: a 997 Hz sine at full scale in one channel reads -3.01 LUFS. Here
/// the node runs alone, without a graph:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_meter::LoudnessMeter;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut meter, controls) = LoudnessMeter::<f32>::new(ChannelMap::MONO)?;
///
/// let mut rig = NodeRig::prepare(&mut meter, RenderConfig::default())?;
/// let [signal] = rig.declaration().audio_inputs().indices()?;
///
/// // Four seconds at 48 kHz, in blocks of 480 samples.
/// for block in 0..400u32 {
///     for (i, x) in rig.audio_input_mut(signal).plane_mut(0).iter_mut().take(480).enumerate() {
///         let n = f64::from(block * 480 + i as u32);
///         *x = (std::f64::consts::TAU * 997.0 * n / 48_000.0).sin() as f32;
///     }
/// #     let start = OutputFrame::new(
/// #         Frame::new(u64::from(block) * 480),
/// #         Alignment::ZERO,
/// #         Arrival::ZERO,
/// #     );
///     rig.run(Samples::new(480), start)?;
/// }
///
/// let loudness = controls.readings.integrated.get().value().unwrap();
/// assert!((loudness.get() + 3.01).abs() < 0.02);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Specification
///
/// The measurement is that of ITU-R BS.1770-5, with the time windows of the European Broadcasting
/// Union (EBU):
///
/// - Each channel is filtered to weigh frequencies as the ear does, then the powers are added with
///   a weight for each speaker (Annex 1, equations 1 to 4).
/// - Speakers at the listener's side weigh 1.41, the others 1, and the low-frequency effects
///   channel nothing (Annex 3, Table 4).
/// - The integrated loudness first drops 400 ms stretches under -70 LUFS, then those more than
///   10 LU under the average of the rest (Annex 1, equations 5 to 7).
/// - The momentary and short-term windows, 400 ms and 3 s, are those of EBU Tech 3341.
/// - The loudness range is that of EBU Tech 3342.
/// - The true peak is measured as [`TruePeakMeter`](crate::TruePeakMeter) does (Annex 2).
///
/// The meter's memory does not grow with the programme. To that end it counts loudness in steps
/// of 0.1 LU, so a stretch within 0.1 LU of the second threshold can fall on either side of it.
#[derive(Debug)]
pub struct LoudnessMeter<F> {
    map: ChannelMap,
    weights: ChannelWeights,
    reset: Reset,
    writers: Parked<LoudnessWriters>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> LoudnessMeter<F> {
    /// Creates a meter for a signal with the channels of `map`, with its reset and readings.
    ///
    /// # Errors
    ///
    /// Returns [`ChannelWeightError`] if:
    ///
    /// - `map` is ambisonic (a format that describes a sound field rather than speakers);
    /// - its channels are not speakers, or not those of a known layout.
    ///
    /// Adding the node to a graph fails if the sample rate is under about 3.4 kHz, too low for its
    /// filter.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::{ChannelCount, ChannelMap};
    /// use tutti_nodes_meter::LoudnessMeter;
    ///
    /// assert!(LoudnessMeter::<f32>::new(ChannelMap::STEREO).is_ok());
    ///
    /// // Two channels with no speaker named have no weights.
    /// let unnamed = ChannelMap::Discrete(ChannelCount::clamped(2));
    /// assert!(LoudnessMeter::<f32>::new(unnamed).is_err());
    /// ```
    pub fn new(map: ChannelMap) -> Result<(Self, LoudnessControls), ChannelWeightError> {
        let weights = channel_weights(&map)?;
        let (momentary_writer, momentary) = cell();
        let (short_term_writer, short_term) = cell();
        let (integrated_writer, integrated) = cell();
        let (range_writer, range) = cell();
        let Cells {
            writers: peak_writers,
            readouts: true_peaks,
        } = cells(map.channels().count());
        let controls = LoudnessControls {
            reset: Reset::new(),
            readings: LoudnessReadings {
                momentary,
                short_term,
                integrated,
                range,
                true_peaks,
            },
        };
        let node = Self {
            map,
            weights,
            reset: controls.reset.clone(),
            writers: Parked::new(LoudnessWriters {
                momentary: momentary_writer,
                short_term: short_term_writer,
                integrated: integrated_writer,
                range: range_writer,
                true_peaks: peak_writers,
            }),
            float: PhantomData,
        };
        Ok((node, controls))
    }
}

impl<F: Float> Node<F> for LoudnessMeter<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let rate = cx.config().sample_rate();
        let meter = Dsp::new(rate, &self.weights).map_err(PrepareError::failed)?;
        let processor = LoudnessProcessor {
            signal,
            meter,
            peaks: TruePeakDsp::new(self.map.channels()),
            reset: self.reset.clone(),
            second: Seconds::new(1.0).to_samples(rate).get().max(1) as u64,
            writers: self.writers.lend()?,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct LoudnessProcessor<F: Float> {
    signal: AudioInput,
    meter: Dsp<F>,
    peaks: TruePeakDsp<F>,
    reset: Reset,
    /// The frames in a second.
    second: u64,
    writers: SlotReceiver<LoudnessWriters>,
}

/// The writers of the readings.
#[derive(Debug)]
struct LoudnessWriters {
    momentary: Writer<Db>,
    short_term: Writer<Db>,
    integrated: Writer<Db>,
    range: Writer<Db>,
    true_peaks: Box<[Writer<Db>]>,
}

impl<F: Float> Processor<F> for LoudnessProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let Some(writers) = self.writers.receive(|_| {}, |_, _| {}) else {
            return;
        };
        let end = Frame::new(
            io.output_frame()
                .get()
                .saturating_add(io.block_frames().get() as u64),
        );
        let reset = self.reset.take();
        if reset {
            self.meter.reset();
            self.peaks.reset();
        }
        let (inputs, _) = io.audio();
        // The signal has the width the meter was built for, so the call only refuses a block it
        // cannot measure, which leaves the windows where they were.
        let signal = inputs.get(self.signal);
        let _ = self.meter.process(&signal);
        let _ = self.peaks.process(&signal);
        for (channel, writer) in writers.true_peaks.iter_mut().enumerate() {
            let peak = ChannelIndex::new(channel).and_then(|c| self.peaks.channel_peak(c));
            writer.set(Reading::new(end, peak));
        }
        writers
            .momentary
            .set(Reading::new(end, self.meter.momentary()));
        writers
            .short_term
            .set(Reading::new(end, self.meter.short_term()));
        // The block that reaches a new second, so the frame the slow readings are stamped with
        // does not depend on how long the blocks before it were.
        let start = io.output_frame().get();
        if reset || start / self.second != end.get() / self.second {
            writers
                .integrated
                .set(Reading::new(end, self.meter.integrated()));
            writers
                .range
                .set(Reading::new(end, self.meter.loudness_range()));
        }
    }
}
