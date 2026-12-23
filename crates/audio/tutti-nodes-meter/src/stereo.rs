//! The stereo meter: correlation, balance, mid and side.

use crate::reading::{Parked, Reading, Readout, Writer, cell};
use core::marker::PhantomData;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_analysis::stereo_reading;
use tutti_dsp_dynamics::{Follower, clamped_ballistics};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_section::OnePoleState;
use tutti_graph_node::{AudioInput, Declaration, Io, Node, PrepareError, Processor, RenderConfig};
use tutti_nodes_control::{Control, DesignedValues, Ports};
use tutti_param::Param;
use tutti_rt_slot::SlotReceiver;
use tutti_units::{Amplitude, Bipolar, Db, Frame, SampleRate, Seconds};

/// The frames a reading is taken over: a stretch of two channels is read in one pass, and the
/// readings are smoothed at this step.
const STRETCH: usize = 16;

/// The time constant of a [`StereoMeter`] at first: 300 ms, as the RMS meter's.
pub const STEREO_TIME: Seconds = crate::RMS_TIME;

/// The cell an app writes to move a [`StereoMeter`]; clones share the cell.
///
/// The time is clamped to zero up to [`MAX_TIME`](crate::MAX_TIME) where the meter reads it, after
/// the control input has moved it; the cell keeps what was written.
#[derive(Clone, Debug)]
pub struct StereoControls {
    /// The time constant of the smoothing of every reading. A control input moves it linearly,
    /// in seconds.
    pub time: Param<Seconds>,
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

/// A stereo meter: the correlation, balance, mid level and side level of two channels, read over
/// stretches of 16 frames by `tutti-dsp-analysis`'s `stereo_reading` and smoothed by a one-pole
/// follower. It has no output.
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
/// [`StereoReadings`] holds four [`Readout`]s, written every block. A stretch of 16 frames is read when
/// it is complete, counted from frame 0 of the graph's outputs, so the readings do not depend on
/// where the blocks were cut; the frames of an incomplete stretch are not in the reading, and the
/// stamp is the output frame the reading covers, up to 15 frames before the end of the block. A
/// silent stretch reads as uncorrelated and centred with no mid and no side. A stretch with a NaN
/// or an infinity reads the same.
///
/// # Controls
///
/// The time is read at the frame each stretch completes, and the follower retargeted when it moved.
///
/// # Latency and idle
///
/// A meter has no latency. It never reports idle, for the reason [`LevelMeter`](crate::LevelMeter)
/// gives.
///
/// # Example
///
/// ```
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_nodes_meter::StereoMeter;
///
/// let (mut meter, _controls, readings) = StereoMeter::<f32>::new();
/// let (declaration, _processor) = meter.prepare(&RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 2);
/// assert_eq!(readings.correlation.get().value(), None);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Debug)]
pub struct StereoMeter<F> {
    time: Param<Seconds>,
    writers: Parked<StereoWriters>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float> StereoMeter<F> {
    /// A meter with the default time constant, the cell that moves it and the readings it writes.
    #[must_use]
    pub fn new() -> (Self, StereoControls, StereoReadings) {
        let controls = StereoControls {
            time: Param::new(STEREO_TIME),
        };
        let (correlation_writer, correlation) = cell();
        let (balance_writer, balance) = cell();
        let (mid_writer, mid) = cell();
        let (side_writer, side) = cell();
        let readings = StereoReadings {
            correlation,
            balance,
            mid,
            side,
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
        (node, controls, readings)
    }
}

impl<F: Float> Node<F> for StereoMeter<F> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let signal = ports.audio_input(ChannelMap::STEREO);
        let time = Control::declare(
            &mut ports,
            self.time.clone(),
            Offset::Linear,
            Seconds::ZERO..=crate::MAX_TIME,
        );
        let rate = config.sample_rate();
        // A stretch is one step of the follower, so its time constants count stretches.
        let step_rate = SampleRate::new(rate.get() / STRETCH as f64).unwrap_or(rate);
        let processor = StereoProcessor {
            signal,
            designed: DesignedValues::new([time.value()]),
            follower: follower(time.value(), step_rate),
            time,
            step_rate,
            states: [OnePoleState::ZERO; 4],
            left: [F::ZERO; STRETCH],
            right: [F::ZERO; STRETCH],
            pending: 0,
            writers: self.writers.lend()?,
        };
        Ok(ports.finish(processor))
    }
}

fn follower(time: f64, step_rate: SampleRate) -> Follower<f64> {
    let time = Seconds::new(time);
    Follower::new(clamped_ballistics(time, time), step_rate)
}

struct StereoProcessor<F: Float> {
    signal: AudioInput,
    time: Control<Seconds>,
    designed: DesignedValues<1>,
    follower: Follower<f64>,
    step_rate: SampleRate,
    /// The smoothed correlation, balance, mid and side.
    states: [OnePoleState<f64>; 4],
    /// The frames of the stretch in progress, `pending` of them.
    left: [F; STRETCH],
    right: [F; STRETCH],
    pending: usize,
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
        let frames = io.block_frames().get();
        let first = io.output_frame().get();
        let (inputs, _) = io.audio();
        let signal = inputs.get(self.signal);
        let (left, right) = (signal.plane(0), signal.plane(1));
        for frame in 0..frames {
            self.left[self.pending] = left[frame];
            self.right[self.pending] = right[frame];
            self.pending += 1;
            if self.pending == STRETCH {
                self.pending = 0;
                let time = self.time.value_at(&inputs, frame);
                if self.designed.update([time]) {
                    self.follower = follower(time, self.step_rate);
                }
                // Both stretches are `STRETCH` long, so the read never refuses; it reads as neutral
                // when the stretch is silent or not finite.
                if let Ok(reading) = stereo_reading(&self.left, &self.right) {
                    let targets = [
                        reading.correlation.get(),
                        reading.balance.get(),
                        reading.mid.get(),
                        reading.side.get(),
                    ];
                    for (state, target) in self.states.iter_mut().zip(targets) {
                        self.follower.step(state, target);
                    }
                }
            }
        }
        let covered = Frame::new((first + frames as u64).saturating_sub(self.pending as u64));
        let level =
            |state: &OnePoleState<f64>| Some(Db::from_amplitude(Amplitude::clamped(state.get())));
        let bipolar = |state: &OnePoleState<f64>| Some(Bipolar::clamped(state.get()));
        writers
            .correlation
            .set(Reading::new(covered, bipolar(&self.states[0])));
        writers
            .balance
            .set(Reading::new(covered, bipolar(&self.states[1])));
        writers
            .mid
            .set(Reading::new(covered, level(&self.states[2])));
        writers
            .side
            .set(Reading::new(covered, level(&self.states[3])));
    }
}
