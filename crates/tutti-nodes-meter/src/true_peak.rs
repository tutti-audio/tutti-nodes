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

/// What an app writes to move a [`TruePeakMeter`]: the request that clears the kept peak.
#[derive(Clone, Debug, Controls)]
pub struct TruePeakControls {
    /// Clears the kept peak; the next block measures from nothing.
    #[controls(skip)]
    pub reset: Reset,
    /// What the app reads of the meter.
    #[controls(skip)]
    pub readings: TruePeakReadings,
}

/// The readings a [`TruePeakMeter`] writes; clones read the same cells.
#[derive(Clone, Debug)]
pub struct TruePeakReadings {
    /// The largest true peak of any channel since the start or the last reset, in dB TP; silence
    /// is `-inf`.
    pub peak: Readout<Db>,
    channels: Box<[Readout<Db>]>,
}

impl TruePeakReadings {
    /// The largest true peak of channel `channel` since the start or the last reset, in dB TP;
    /// silence is `-inf`. `None` for a channel the meter lacks.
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

/// The writers of a true-peak meter.
#[derive(Debug)]
struct TruePeakWriters {
    peak: Writer<Db>,
    channels: Box<[Writer<Db>]>,
}

/// A true-peak meter: the largest magnitude of the signal oversampled four times by the 48-tap
/// interpolating filter of ITU-R BS.1770-5 Annex 2, kept until the app resets it. It has no
/// output.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new).
///
/// There is no control input, since nothing the meter does is moved while it runs;
/// [`TruePeakControls`] has the request that clears the hold. The meter has no audio output, as
/// [`LevelMeter`](crate::LevelMeter) explains.
///
/// # Readings
///
/// A [`Readout`] for each channel and one for the largest of them, each written every block: the
/// kept peak in dB TP, stamped with the output frame at the end of the block. A NaN in the signal does not count as a peak, and an infinity holds the
/// largest peak an `f64` has until the reset. The filter's coefficients are the standard's for
/// 48 kHz; the dsp meter reads any rate with them, within the standard's allowance at 48 kHz and
/// above.
///
/// # Latency and idle
///
/// A meter has no latency. It never reports idle, because the kept peak is a running state a
/// skip would not change but the stamp of each block is what tells a reader the graph is running.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_meter::TruePeakMeter;
///
/// let (mut meter, controls) = TruePeakMeter::<f32>::new(ChannelMap::STEREO);
/// let (declaration, _processor) = prepare_alone(&mut meter, &RenderConfig::default())?;
/// assert!(declaration.audio_outputs().is_empty());
/// controls.reset.request();
/// assert_eq!(controls.readings.peak.get().value(), None);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct TruePeakMeter<F> {
    map: ChannelMap,
    reset: Reset,
    writers: Parked<TruePeakWriters>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> TruePeakMeter<F> {
    /// A meter over `map`, and the request that clears it, with the readings it writes in
    /// [`readings`](TruePeakControls::readings). Allocates.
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
