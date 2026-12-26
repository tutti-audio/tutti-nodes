//! The stereo meter: correlation, balance, mid and side.

use crate::reading::{Parked, Reading, Readout, Writer, cell};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_analysis::StereoSums;
use tutti_dsp_dynamics::Follower;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_section::OnePoleState;
use tutti_graph_node::{
    AudioInput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, DesignedValues, Grid, Ports};
use tutti_param::{Controls, Param};
use tutti_rt_slot::SlotReceiver;
use tutti_units::{Ballistics, Bipolar, Db, Frame, SampleRate, Seconds};

/// The frames the smoothing time is read on, counted from frame 0 of the graph's outputs.
const GRID: usize = 16;

/// The time constant of a [`StereoMeter`] at first: 300 ms, as the RMS meter's.
pub const STEREO_TIME: Seconds = crate::RMS_TIME;

/// The cell an app writes to move a [`StereoMeter`]; clones share the cell.
///
/// The time is clamped to zero up to [`MAX_TIME`](crate::MAX_TIME) where the meter reads it, after
/// the control input has moved it; the cell keeps what was written.
#[derive(Clone, Debug, Controls)]
pub struct StereoControls {
    /// The time constant of the smoothing of every reading. A control input moves it linearly,
    /// in seconds.
    pub time: Param<Seconds>,
    /// What the app reads of the meter.
    #[controls(skip)]
    pub readings: StereoReadings,
}

/// The readings a [`StereoMeter`] writes; clones read the same cells.
#[derive(Clone, Debug)]
pub struct StereoReadings {
    /// The inter-channel correlation: +1 for identical channels, 0 for uncorrelated ones, -1 for
    /// inverted ones.
    pub correlation: Readout<Bipolar>,
    /// Where the energy sits: -1 for a silent right channel, +1 for a silent left, 0 for equal
    /// levels.
    pub balance: Readout<Bipolar>,
    /// The RMS level of the mid, `(l + r) / 2`, in dB relative to full scale.
    pub mid: Readout<Db>,
    /// The RMS level of the side, `(l - r) / 2`, in dB relative to full scale.
    pub side: Readout<Db>,
}

/// A stereo meter: the correlation, balance, mid level and side level of two channels. A one-pole
/// follower smooths each of the five mean products of `tutti-dsp-analysis`'s [`StereoSums`] (of
/// `l l`, `r r`, `l r`, and of the squares of the mid and of the side), and the readings are read
/// from the smoothed sums, so the correlation and the balance are those of the recent signal
/// weighted by its level. It has no output.
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. audio input 0: the stereo signal;
/// 2. audio input 1: the time control input, mono, an offset in seconds.
///
/// The meter has no audio output, as [`LevelMeter`](crate::LevelMeter) explains.
///
/// # Readings
///
/// [`StereoReadings`] holds four [`Readout`]s, written every block with the readings at its last
/// frame and stamped with the output frame at its end. Before any sound the meter reads
/// uncorrelated and centred, with no mid and no side; the silence after a signal lowers every sum
/// alike, so the levels fall while the correlation and the balance stay those of the signal. A frame
/// with a NaN or an infinity is left out of all five sums.
///
/// # Controls
///
/// The time is read at every frame that is a multiple of 16 (counted from frame 0 of the graph's
/// outputs), and the follower retargeted when it moved, so the readings at a frame do not depend on
/// where the blocks were cut.
///
/// # Latency and idle
///
/// A meter has no latency. It never reports idle, for the reason [`LevelMeter`](crate::LevelMeter)
/// gives.
///
/// # Example
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_meter::StereoMeter;
///
/// let (mut meter, controls) = StereoMeter::<f32>::new();
/// let (declaration, _processor) = prepare_alone(&mut meter, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// assert_eq!(controls.readings.correlation.get().value(), None);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct StereoMeter<F> {
    time: Param<Seconds>,
    writers: Parked<StereoWriters>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> StereoMeter<F> {
    /// A meter with the default time constant, and the cell that moves it, with the readings it
    /// writes in [`readings`](StereoControls::readings).
    #[must_use]
    pub fn new() -> (Self, StereoControls) {
        let (correlation_writer, correlation) = cell();
        let (balance_writer, balance) = cell();
        let (mid_writer, mid) = cell();
        let (side_writer, side) = cell();
        let controls = StereoControls {
            time: Param::new(STEREO_TIME),
            readings: StereoReadings {
                correlation,
                balance,
                mid,
                side,
            },
        };
        let node = Self {
            time: controls.time.clone(),
            writers: Parked::new(StereoWriters {
                correlation: correlation_writer,
                balance: balance_writer,
                mid: mid_writer,
                side: side_writer,
            }),
            float: PhantomData,
        };
        (node, controls)
    }
}

impl<F: Float> Node<F> for StereoMeter<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signal = ports.audio_input(ChannelMap::STEREO);
        let time = Control::declare(
            &mut ports,
            self.time.clone(),
            Offset::Linear,
            Seconds::ZERO..=crate::MAX_TIME,
        );
        let rate = cx.config().sample_rate();
        let processor = StereoProcessor {
            signal,
            designed: DesignedValues::new([time.value()]),
            follower: follower(time.value(), rate),
            time,
            rate,
            states: [OnePoleState::ZERO; 5],
            float: PhantomData,
            writers: self.writers.lend()?,
        };
        Ok(ports.finish(processor))
    }
}

fn follower(time: f64, rate: SampleRate) -> Follower<f64> {
    let time = Seconds::new(time);
    Follower::new(Ballistics::clamped(time, time), rate)
}

struct StereoProcessor<F: Float> {
    signal: AudioInput,
    time: Control<Seconds>,
    designed: DesignedValues<1>,
    follower: Follower<f64>,
    rate: SampleRate,
    /// The smoothed sums, in the order of [`StereoSums`]'s fields.
    states: [OnePoleState<f64>; 5],
    float: PhantomData<fn() -> F>,
    writers: SlotReceiver<StereoWriters>,
}

/// The writers of the four readings.
#[derive(Debug)]
struct StereoWriters {
    correlation: Writer<Bipolar>,
    balance: Writer<Bipolar>,
    mid: Writer<Db>,
    side: Writer<Db>,
}

impl<F: Float> Processor<F> for StereoProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let Some(writers) = self.writers.receive(|_| {}, |_, _| {}) else {
            return;
        };
        let frames = io.block_frames();
        let first = io.output_frame();
        let end = Frame::new(first.get().saturating_add(frames.get() as u64));
        let (inputs, _) = io.audio();
        let signal = inputs.get(self.signal);
        let (left, right) = (signal.plane(0), signal.plane(1));
        for cell in Grid::new(GRID).cells(first, frames) {
            if cell.on_grid {
                let time = self.time.value_at(&inputs, cell.range.start);
                if self.designed.update([time]) {
                    self.follower = follower(time, self.rate);
                }
            }
            for frame in cell.range {
                // Both stretches are one frame long, so the sums are never refused.
                let Ok(sums) = StereoSums::new(&left[frame..=frame], &right[frame..=frame]) else {
                    continue;
                };
                let targets = [sums.left, sums.right, sums.cross, sums.mid, sums.side];
                for (state, target) in self.states.iter_mut().zip(targets) {
                    self.follower.step(state, target);
                }
            }
        }
        let [left, right, cross, mid, side] = self.states.map(|state| state.get());
        let reading = StereoSums {
            left,
            right,
            cross,
            mid,
            side,
        }
        .reading();
        writers
            .correlation
            .set(Reading::new(end, Some(reading.correlation)));
        writers
            .balance
            .set(Reading::new(end, Some(reading.balance)));
        writers
            .mid
            .set(Reading::new(end, Some(Db::from_amplitude(reading.mid))));
        writers
            .side
            .set(Reading::new(end, Some(Db::from_amplitude(reading.side))));
    }
}
