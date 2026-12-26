//! The true-peak meter of ITU-R BS.1770.

use crate::reading::{Cells, Parked, Reading, Readout, Reset, Writer, cell, cells};
use core::marker::PhantomData;
use tutti_buffers::{ChannelIndex, ChannelMap, Float};
use tutti_dsp_dynamics::TruePeakMeter as Dsp;
use tutti_graph_node::{
    AudioInput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::Controls;
use tutti_rt_slot::SlotReceiver;
use tutti_units::{Db, Frame};

/// The reset and the readings of a [`TruePeakMeter`].
///
/// Keep it when the node goes into the graph. Clones are the same meter.
#[derive(Clone, Debug, Controls)]
pub struct TruePeakControls {
    /// Forgets the highest peak so far.
    #[controls(skip)]
    pub reset: Reset,
    /// What the meter measured.
    #[controls(skip)]
    pub readings: TruePeakReadings,
}

/// The readings of a [`TruePeakMeter`].
///
/// Each is the highest peak since the start or the last reset, in dB TP (decibels relative to
/// full scale, peaks between samples included). Silence is `-inf`. Clones read the same meter.
#[derive(Clone, Debug)]
pub struct TruePeakReadings {
    /// The highest peak of any channel.
    pub peak: Readout<Db>,
    channels: Box<[Readout<Db>]>,
}

impl TruePeakReadings {
    /// Returns the highest peak of `channel`, or `None` if the meter has no such channel.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_meter::TruePeakMeter;
    ///
    /// let (_node, controls) = TruePeakMeter::<f32>::new(ChannelMap::STEREO);
    /// assert!(controls.readings.channel(1).is_some());
    /// assert!(controls.readings.channel(2).is_none());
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

/// The writers of a true-peak meter.
#[derive(Debug)]
struct TruePeakWriters {
    peak: Writer<Db>,
    channels: Box<[Writer<Db>]>,
}

/// A true-peak meter: the highest peak of a signal, including those between its samples.
///
/// A wave can rise higher between two samples than either of them, and then distort on playback.
/// A sample peak meter, such as [`LevelMeter`](crate::LevelMeter) with
/// [`Level::Peak`](crate::Level::Peak), cannot see that.
///
/// The meter keeps the highest peak it has seen until you reset it.
///
/// A NaN in the signal does not count. An infinity reads as the largest number there is, until the
/// next reset.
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
/// A meter adds no latency and has no tail. It never rests.
///
/// # Examples
///
/// A tone at a quarter of the sample rate, sampled beside its crests. No sample is above 0.707
/// (-3 dB), yet the wave reaches full scale (0 dB). Here the node runs alone, without a graph:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_nodes_meter::TruePeakMeter;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut meter, controls) = TruePeakMeter::<f32>::new(ChannelMap::MONO);
///
/// let mut rig = NodeRig::prepare(&mut meter, RenderConfig::default())?;
/// let [signal] = rig.declaration().audio_inputs().indices()?;
/// for (n, x) in rig.audio_input_mut(signal).plane_mut(0).iter_mut().enumerate() {
///     // A quarter turn per sample, starting half way to the crest.
///     *x = (std::f32::consts::FRAC_PI_2 * n as f32 + std::f32::consts::FRAC_PI_4).sin();
/// }
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(480), start)?;
///
/// let peak = controls.readings.peak.get().value().unwrap();
/// assert!(peak.get().abs() < 0.1); // 0 dB, not -3 dB
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Specification
///
/// The meter is that of ITU-R BS.1770-5, Annex 2. It works out three more points between every
/// two samples (*four times oversampling*) with the example filter the standard gives. At the
/// quarter-rate tone above it is within 0.17 dB of the true peak, and within 0.69 dB at any
/// frequency.
///
/// The standard's filter is written for 48 kHz and allows less oversampling at higher rates. This
/// meter oversamples four times at every rate, which is within that allowance at 48 kHz and above.
#[derive(Debug)]
pub struct TruePeakMeter<F> {
    map: ChannelMap,
    reset: Reset,
    writers: Parked<TruePeakWriters>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> TruePeakMeter<F> {
    /// Creates a meter for a signal with the channels of `map`, with its reset and readings.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_meter::TruePeakMeter;
    ///
    /// let (_node, controls) = TruePeakMeter::<f32>::new(ChannelMap::STEREO);
    /// assert_eq!(controls.readings.channels(), 2);
    /// assert_eq!(controls.readings.peak.get().value(), None);
    /// ```
    #[must_use]
    pub fn new(map: ChannelMap) -> (Self, TruePeakControls) {
        let (peak_writer, peak) = cell();
        let Cells {
            writers: channel_writers,
            readouts: channels,
        } = cells(map.channels().count());
        let controls = TruePeakControls {
            reset: Reset::new(),
            readings: TruePeakReadings { peak, channels },
        };
        let node = Self {
            map,
            reset: controls.reset.clone(),
            writers: Parked::new(TruePeakWriters {
                peak: peak_writer,
                channels: channel_writers,
            }),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for TruePeakMeter<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let processor = TruePeakProcessor {
            signal,
            meter: Dsp::new(self.map.channels()),
            reset: self.reset.clone(),
            writers: self.writers.lend()?,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct TruePeakProcessor<F: Float> {
    signal: AudioInput,
    meter: Dsp<F>,
    reset: Reset,
    writers: SlotReceiver<TruePeakWriters>,
}

impl<F: Float> Processor<F> for TruePeakProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let Some(writers) = self.writers.receive(|_| {}, |_, _| {}) else {
            return;
        };
        let end = Frame::new(
            io.output_frame()
                .get()
                .saturating_add(io.block_frames().get() as u64),
        );
        if self.reset.take() {
            self.meter.reset();
        }
        let (inputs, _) = io.audio();
        // The signal has the width the meter was built for, so the call only refuses a block it
        // cannot measure, which leaves the peak where it was.
        let _ = self.meter.process(&inputs.get(self.signal));
        writers.peak.set(Reading::new(end, Some(self.meter.peak())));
        for (channel, writer) in writers.channels.iter_mut().enumerate() {
            let peak = ChannelIndex::new(channel).and_then(|c| self.meter.channel_peak(c));
            writer.set(Reading::new(end, peak));
        }
    }
}
