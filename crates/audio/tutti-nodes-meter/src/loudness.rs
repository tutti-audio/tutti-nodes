//! The loudness meter of ITU-R BS.1770.

use crate::reading::{Parked, Reading, Readout, Reset, Writer, cell};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_dynamics::{
    ChannelWeightError, ChannelWeights, LoudnessMeter as Dsp, channel_weights,
};
use tutti_graph_node::{AudioInput, Declaration, Io, Node, PrepareError, Processor, RenderConfig};
use tutti_rt_metrics::{Gauge, GaugeWriter, gauge};
use tutti_rt_slot::SlotReceiver;
use tutti_units::{Db, Frame, Seconds};

/// What an app writes to move a [`LoudnessMeter`]: the request that starts the measurement again.
#[derive(Clone, Debug)]
pub struct LoudnessControls {
    /// Clears the integrated loudness and the loudness range, and the windows of the momentary
    /// and short-term loudness; the next block measures from nothing.
    pub reset: Reset,
}

/// The readings a [`LoudnessMeter`] writes; clones read the same cells.
///
/// A loudness is in LUFS (LKFS), and the loudness range in LU; both are a [`Db`]. A reading holds
/// `None` until its window has filled, and `-inf` for silence.
#[derive(Clone, Debug)]
pub struct LoudnessReadings {
    /// The last gating block of 400 ms, not gated (EBU Tech 3341).
    pub momentary: Readout<Db>,
    /// The last 3 s, not gated (EBU Tech 3341).
    pub short_term: Readout<Db>,
    /// Everything since the start or the last reset, gated (BS.1770-5, eq. 5 to 7). Refreshed
    /// once per second of output frames.
    pub integrated: Readout<Db>,
    /// The loudness range of everything since the start or the last reset (EBU Tech 3342).
    /// Refreshed once per second of output frames.
    pub range: Readout<Db>,
    /// The gating blocks past the history the meter was built with, which the integrated loudness
    /// leaves out. Refreshed once per second of output frames.
    pub dropped_blocks: Gauge<u32>,
}

/// A loudness meter of a signal: the measurement of ITU-R BS.1770-5 over `tutti-dsp-dynamics`'
/// `LoudnessMeter`, with no output.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the signal, of the [`ChannelMap`] given to [`new`](Self::new).
///
/// The map must be a layout of a known sound system (a discrete map has no speaker angles to weigh
/// by), and the channels are weighted by their place: the surrounds 1.41, the LFE nothing. There is
/// no control input, since the meter has no value an app moves while it runs; [`LoudnessControls`]
/// has the request that starts it again. The meter has no audio output, as [`LevelMeter`](crate::LevelMeter)
/// explains.
///
/// # Readings
///
/// [`LoudnessReadings`] holds four [`Readout`]s and a gauge of dropped blocks. The momentary and short-term loudness are written
/// every block. The integrated loudness, the loudness range and the count of dropped blocks are a
/// pass over the stored gating blocks (the integrated) and over a histogram of 1000 bins (the
/// range), so they are written once per second of output frames, at the first block that ends in
/// a new second. The pass is bounded by the `history` given to [`new`](Self::new), and the loop is
/// fixed when the meter is built; a day of history is 9.6 ms for the pass, an hour 0.4 ms, so
/// `history` is the longest programme the integrated loudness is asked of.
///
/// # Latency and idle
///
/// A meter has no latency. It never reports idle: its integrated loudness is a running measurement
/// whose store a skipped silence would not advance, and every reading is stamped with the frame of
/// its block, which a reader needs to advance to tell a quiet signal from a stalled graph.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_meter::LoudnessMeter;
/// use tutti_units::Seconds;
///
/// let (mut meter, _controls, readings) =
///     LoudnessMeter::<f32>::new(ChannelMap::STEREO, Seconds::new(3_600.0))?;
/// let (declaration, _processor) = meter.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 1);
/// assert_eq!(readings.momentary.get().value(), None);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct LoudnessMeter<F> {
    map: ChannelMap,
    weights: ChannelWeights,
    history: Seconds,
    reset: Reset,
    writers: Parked<LoudnessWriters>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> LoudnessMeter<F> {
    /// A meter over `map`, keeping the gating blocks of `history` of signal for the integrated
    /// loudness (at most a day), the request that clears it and the readings it writes. Allocates.
    ///
    /// # Errors
    ///
    /// [`ChannelWeightError`] when `map` is ambisonic or its channels are not the speakers of a
    /// sound system.
    pub fn new(
        map: ChannelMap,
        history: Seconds,
    ) -> Result<(Self, LoudnessControls, LoudnessReadings), ChannelWeightError> {
        let weights = channel_weights(&map)?;
        let controls = LoudnessControls {
            reset: Reset::new(),
        };
        let (momentary_writer, momentary) = cell();
        let (short_term_writer, short_term) = cell();
        let (integrated_writer, integrated) = cell();
        let (range_writer, range) = cell();
        let (dropped_blocks_writer, dropped_blocks) = gauge(0);
        let readings = LoudnessReadings {
            momentary,
            short_term,
            integrated,
            range,
            dropped_blocks,
        };
        let node = Self {
            map,
            weights,
            history,
            reset: controls.reset.clone(),
            writers: Parked::new(LoudnessWriters {
                momentary: momentary_writer,
                short_term: short_term_writer,
                integrated: integrated_writer,
                range: range_writer,
                dropped_blocks: dropped_blocks_writer,
            }),
            float: PhantomData,
        };
        Ok((node, controls, readings))
    }
}

impl<F: Float> Node<F> for LoudnessMeter<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(self.map);
        let rate = config.sample_rate();
        let meter = Dsp::new(rate, &self.weights, self.history).map_err(PrepareError::failed)?;
        let processor = LoudnessProcessor {
            signal,
            meter,
            reset: self.reset.clone(),
            second: Seconds::new(1.0).to_samples(rate).get().max(1) as u64,
            refreshed: None,
            writers: self.writers.lend()?,
        };
        Ok((ports, Box::new(processor)))
    }
}

struct LoudnessProcessor<F: Float> {
    signal: AudioInput,
    meter: Dsp<F>,
    reset: Reset,
    /// The frames in a second.
    second: u64,
    /// The second of output frames the slow readings were last written in.
    refreshed: Option<u64>,
    writers: SlotReceiver<LoudnessWriters>,
}

/// The writers of the five readings.
#[derive(Debug)]
struct LoudnessWriters {
    momentary: Writer<Db>,
    short_term: Writer<Db>,
    integrated: Writer<Db>,
    range: Writer<Db>,
    dropped_blocks: GaugeWriter<u32>,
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
        if self.reset.take() {
            self.meter.reset();
            self.refreshed = None;
        }
        let (inputs, _) = io.audio();
        // The signal has the width the meter was built for, so the call only refuses a block it
        // cannot measure, which leaves the windows where they were.
        let _ = self.meter.process(&inputs.get(self.signal));
        writers
            .momentary
            .set(Reading::new(end, self.meter.momentary()));
        writers
            .short_term
            .set(Reading::new(end, self.meter.short_term()));
        let second = end.get() / self.second;
        if self.refreshed != Some(second) {
            self.refreshed = Some(second);
            writers
                .integrated
                .set(Reading::new(end, self.meter.integrated()));
            writers
                .range
                .set(Reading::new(end, self.meter.loudness_range()));
            writers
                .dropped_blocks
                .set(u32::try_from(self.meter.dropped_blocks()).unwrap_or(u32::MAX));
        }
    }
}
