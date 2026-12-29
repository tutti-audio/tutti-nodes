//! The stereo meter: correlation, balance, mid and side.

use crate::reading::{Parked, Reading, Readout, Writer, cell};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_analysis::StereoSums;
use tutti_dsp_dynamics::Follower;
use tutti_dsp_interpolation::Offset;
use tutti_dsp_section::OnePoleState;
use tutti_graph_controls::{Control, DesignedValues, Grid, Ports};
use tutti_graph_node::{
    AudioInput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_param::{Controls, Param};
use tutti_rt_slot::SlotReceiver;
use tutti_units::{Ballistics, Bipolar, Db, Frame, SampleRate, Seconds};

/// The frames the smoothing time is read on, counted from frame 0 of the graph's outputs.
const GRID: usize = 16;

/// The default smoothing time of a [`StereoMeter`], the same as [`RMS_TIME`](crate::RMS_TIME).
pub const STEREO_TIME: Seconds = crate::RMS_TIME;

/// The knob and the readings of a [`StereoMeter`].
///
/// Keep it when the node goes into the graph. Clones are the same knob and the same readings.
///
/// The node limits the time to 0 up to [`MAX_TIME`](crate::MAX_TIME) when it reads it, and takes
/// NaN as 0. The knob keeps what you wrote.
#[derive(Clone, Debug, Controls)]
pub struct StereoControls {
    /// The time constant of the smoothing: larger values give a calmer, slower meter.
    pub time: Param<Seconds>,
    /// What the meter measured. See [Reading a meter](crate#reading-a-meter).
    #[controls(skip)]
    pub readings: StereoReadings,
}

/// The readings of a [`StereoMeter`].
///
/// Clones read the same meter.
#[derive(Clone, Debug)]
pub struct StereoReadings {
    /// How alike the two channels are.
    ///
    /// +1 means identical, 0 unrelated, and -1 one the inverse of the other. Near -1 they cancel
    /// when played as one mono channel.
    pub correlation: Readout<Bipolar>,
    /// Which side is louder: -1 is all left, +1 all right, and 0 equal levels.
    pub balance: Readout<Bipolar>,
    /// The RMS level of the *mid*, `(left + right) / 2`: what both channels share. In dB.
    pub mid: Readout<Db>,
    /// The RMS level of the *side*, `(left - right) / 2`: how the channels differ. In dB.
    pub side: Readout<Db>,
}

/// A stereo meter: how alike the two channels are, and where the sound sits between them.
///
/// Use it to check that a stereo mix still sounds right in mono, or that it leans to one side.
///
/// The readings describe the recent signal, with loud moments counting for more than quiet ones.
/// Before any sound it reads a correlation and a balance of 0, with mid and side at `-inf`. In
/// the silence after a sound the two levels fall, while the correlation and the balance stay.
///
/// A frame with a NaN or an infinity in either channel is left out.
///
/// The length of the blocks the graph computes does not change the readings at a given frame.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the stereo signal: channel 0 is left, channel 1 right |
/// | audio input 1 | the time control input, mono: seconds to add to the time |
///
/// It has no audio output.
///
/// # Latency, tail and idle
///
/// A meter adds no latency and has no tail. It never rests.
///
/// # Examples
///
/// The same signal in both channels is mono: fully correlated, centred, with no side. Here the
/// node runs alone, without a graph:
///
/// ```
/// use tutti_nodes_meter::StereoMeter;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut meter, controls) = StereoMeter::<f32>::new();
///
/// let mut rig = NodeRig::prepare(&mut meter, RenderConfig::default())?;
/// let [signal, _time] = rig.declaration().audio_inputs().indices()?;
/// for channel in 0..2 {
///     rig.audio_input_mut(signal).plane_mut(channel).fill(0.5);
/// }
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(480), start)?;
///
/// let readings = &controls.readings;
/// assert_eq!(readings.correlation.get().value().unwrap().get(), 1.0);
/// assert_eq!(readings.balance.get().value().unwrap().get(), 0.0);
/// assert_eq!(readings.side.get().value().unwrap().get(), f64::NEG_INFINITY);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Algorithm
///
/// Five averages are smoothed over time: of `left²`, `right²`, `left × right`, `mid²` and
/// `side²`. The readings are then worked out from the averages, as
/// `tutti_dsp_analysis::StereoSums` does.
#[derive(Debug)]
pub struct StereoMeter<F> {
    time: Param<Seconds>,
    writers: Parked<StereoWriters>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> StereoMeter<F> {
    /// Creates a stereo meter, with its knob and readings.
    ///
    /// The time starts at [`STEREO_TIME`].
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_meter::{STEREO_TIME, StereoMeter};
    ///
    /// let (_node, controls) = StereoMeter::<f32>::new();
    /// assert_eq!(controls.time.load(), STEREO_TIME);
    /// assert_eq!(controls.readings.correlation.get().value(), None);
    /// ```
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
