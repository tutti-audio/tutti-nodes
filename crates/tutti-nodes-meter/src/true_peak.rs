//! The true-peak meter of ITU-R BS.1770.

use crate::reading::{Parked, Reading, Readout, Reset, Writer, cell};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::TruePeakMeter as Dsp;
use tutti_graph_node::{AudioInput, Declaration, Io, Node, PrepareError, Processor, RenderConfig};
use tutti_rt_slot::SlotReceiver;
use tutti_units::{Db, Frame};

/// What an app writes to move a [`TruePeakMeter`]: the request that clears the kept peak.
#[derive(Clone, Debug)]
pub struct TruePeakControls {
    /// Clears the kept peak; the next block measures from nothing.
    pub reset: Reset,
}

/// The reading a [`TruePeakMeter`] writes; clones read the same cell.
#[derive(Clone, Debug)]
pub struct TruePeakReadings {
    /// The largest true peak of any channel since the start or the last reset, in dB TP; silence
    /// is `-inf`.
    pub peak: Readout<Db>,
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
/// One [`Readout`], written every block: the kept peak in dB TP, stamped with the output frame at the
/// end of the block. A NaN in the signal does not count as a peak, and an infinity holds the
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
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_meter::TruePeakMeter;
///
/// let (mut meter, controls, readings) = TruePeakMeter::<f32>::new(ChannelMap::STEREO);
/// let (declaration, _processor) = meter.prepare(&RenderConfig::default())?;
/// assert!(declaration.audio_outputs().is_empty());
/// controls.reset.request();
/// assert_eq!(readings.peak.get().value(), None);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct TruePeakMeter<F> {
    map: ChannelMap,
    reset: Reset,
    writer: Parked<Writer<Db>>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> TruePeakMeter<F> {
    /// A meter over `map`, the request that clears it and the reading it writes.
    #[must_use]
    pub fn new(map: ChannelMap) -> (Self, TruePeakControls, TruePeakReadings) {
        let controls = TruePeakControls {
            reset: Reset::new(),
        };
        let (writer, peak) = cell();
        let readings = TruePeakReadings { peak };
        let node = Self {
            map,
            reset: controls.reset.clone(),
            writer: Parked::new(writer),
            float: PhantomData,
        };
        (node, controls, readings)
    }
}

impl<F: Float> Node<F> for TruePeakMeter<F> {
    fn prepare(
        &mut self,
        _config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let processor = TruePeakProcessor {
            signal,
            meter: Dsp::new(self.map.channels()),
            reset: self.reset.clone(),
            peak: self.writer.lend()?,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct TruePeakProcessor<F: Float> {
    signal: AudioInput,
    meter: Dsp<F>,
    reset: Reset,
    peak: SlotReceiver<Writer<Db>>,
}

impl<F: Float> Processor<F> for TruePeakProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let Some(peak) = self.peak.receive(|_| {}, |_, _| {}) else {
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
        peak.set(Reading::new(end, Some(self.meter.peak())));
    }
}
