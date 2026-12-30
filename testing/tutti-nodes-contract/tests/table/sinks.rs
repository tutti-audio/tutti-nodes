//! The sinks of the table with what reads each: an entry's `sink`.

use crate::row::Width;
use crate::table::phrase;
use tutti_buffers::{ChannelMap, PlanesBuf};
use tutti_graph_contract::{Combine, Instance, SinkReading};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_nodes_feedback::feedback;
use tutti_nodes_meter::{
    Level, LevelMeter, LoudnessMeter, Reading, ReadingValue, StereoMeter, TruePeakMeter,
};
use tutti_nodes_tap::{AudioTap, EventTap, Pull, TapItem};
use tutti_units::{Frame, Samples};

/// What fills a list with the readings of a call, given its frames.
type Read = Box<dyn FnMut(usize, &mut Vec<SinkReading>)>;

/// A sink's instance and what reads it, before the row says over how many frames.
pub(crate) struct Sink<F: Width> {
    instance: Instance<F>,
    read: Read,
}

impl<F: Width> Sink<F> {
    fn new(instance: Instance<F>, mut read: impl FnMut(&mut Vec<SinkReading>) + 'static) -> Self {
        Self::by_call(instance, move |_, out| read(out))
    }

    /// As `new`, for what is told the frames of each call.
    fn by_call(
        instance: Instance<F>,
        read: impl FnMut(usize, &mut Vec<SinkReading>) + 'static,
    ) -> Self {
        Self {
            instance,
            read: Box::new(read),
        }
    }

    /// The instance with its readings, compared over `frames` frames, every cut ending a block on
    /// every multiple of `meet`.
    pub(crate) fn read_over(self, (frames, meet): (usize, usize)) -> Instance<F> {
        self.instance
            .with_readings(Samples::new(frames), Samples::new(meet), self.read)
    }
}

const STEREO: ChannelMap = ChannelMap::STEREO;

/// The frames of a tap's ring, which holds what arrives between two reads.
const TAP_RING: usize = 1 << 16;

/// The frames lost, as a reading of the `slot`.
fn lost(slot: usize, lost: u64) -> SinkReading {
    SinkReading::new(slot, 0, Some(lost as f64), Combine::Latest)
}

/// One item of a stream.
fn item(slot: usize, frame: u64, value: f64) -> SinkReading {
    SinkReading::new(slot, frame, Some(value), Combine::Each)
}

/// Every sample of the tap's stream, and the frames it lost.
pub(crate) fn audio_tap<F: Width>() -> Sink<F> {
    let (node, mut reader) = AudioTap::<F>::new(STEREO, Samples::new(TAP_RING));
    let channels = reader.channels().count();
    let mut buffer = PlanesBuf::<F>::zero(reader.channels(), Samples::new(512));
    Sink::new(Instance::new(node), move |out| {
        out.push(lost(channels, reader.losses().get() as u64));
        while let Pull::Ready(span) = reader.pull(buffer.as_planes_mut()) {
            let planes = buffer.as_planes();
            for channel in 0..channels {
                let samples = &planes.plane(channel)[..span.frames.get()];
                for (frame, &x) in (span.start.get()..).zip(samples) {
                    out.push(item(channel, frame, x.into()));
                }
            }
        }
    })
}

/// Every word of every packet of the tap's stream, and the events it lost.
pub(crate) fn event_tap<F: Width>() -> Sink<F> {
    let (node, mut reader) = EventTap::<F>::new(256);
    Sink::new(Instance::new(node).with_events(0, phrase()), move |out| {
        out.push(lost(4, reader.losses().lost));
        while let Pull::Ready(queued) = reader.pull() {
            let TapItem::Event(event) = queued else {
                continue;
            };
            for (slot, &word) in event.event.words().iter().enumerate() {
                out.push(item(slot, event.frame.get(), f64::from(word)));
            }
        }
    })
}

/// What the return of the send's pair plays, stamped with the frame of the input it is, and the
/// frames the two halves lost. The delay of the pair is the longest block.
pub(crate) fn feedback_send<F: Width>() -> Sink<F> {
    let config = RenderConfig::default();
    let delay = config.max_block().get();
    let (send, mut back) = feedback::<F>(STEREO, Samples::new(delay)).expect("a delay");
    let losses = send.losses();
    let mut rig = NodeRig::prepare(&mut back, config).expect("the return prepares");
    let [output] = rig
        .declaration()
        .audio_outputs()
        .indices()
        .expect("one output");
    let mut at = 0_u64;
    Sink::by_call(Instance::new(send), move |frames, out| {
        let place = OutputFrame::new(
            Frame::new(at),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        rig.run(Samples::new(frames), place)
            .expect("the return runs");
        for (slot, plane) in rig.audio_output(output).iter().enumerate() {
            for (frame, &x) in (at..).zip(plane) {
                if let Some(input) = frame.checked_sub(delay as u64) {
                    out.push(item(slot, input, x.into()));
                }
            }
        }
        out.push(lost(2, losses.get().get() as u64));
        at += frames as u64;
    })
}

/// A reading of a meter's cell.
fn reading<Q: ReadingValue>(slot: usize, reading: Reading<Q>) -> SinkReading {
    SinkReading::new(
        slot,
        reading.frame().get(),
        reading.value().map(tutti_units::Quantity::get),
        Combine::Latest,
    )
}

pub(crate) fn level_meter<F: Width>() -> Sink<F> {
    let (node, controls) = LevelMeter::<F>::new(STEREO, Level::Rms);
    let readings = controls.readings;
    Sink::new(Instance::new(node), move |out| {
        for c in 0..readings.channels() {
            out.push(reading(c, readings.channel(c).expect("a channel")));
        }
    })
}

pub(crate) fn loudness_meter<F: Width>() -> Sink<F> {
    let (node, controls) = LoudnessMeter::<F>::new(STEREO).expect("a layout");
    let readings = controls.readings;
    Sink::new(Instance::new(node), move |out| {
        let four = [
            &readings.momentary,
            &readings.short_term,
            &readings.integrated,
            &readings.range,
        ];
        for (slot, readout) in four.into_iter().enumerate() {
            out.push(reading(slot, readout.get()));
        }
        for c in 0..readings.channels() {
            out.push(reading(4 + c, readings.true_peak(c).expect("a channel")));
        }
    })
}

pub(crate) fn stereo_meter<F: Width>() -> Sink<F> {
    let (node, controls) = StereoMeter::<F>::new();
    let readings = controls.readings;
    Sink::new(Instance::new(node), move |out| {
        out.push(reading(0, readings.correlation.get()));
        out.push(reading(1, readings.balance.get()));
        out.push(reading(2, readings.mid.get()));
        out.push(reading(3, readings.side.get()));
    })
}

pub(crate) fn true_peak_meter<F: Width>() -> Sink<F> {
    let (node, controls) = TruePeakMeter::<F>::new(STEREO);
    let readings = controls.readings;
    Sink::new(Instance::new(node), move |out| {
        out.push(reading(0, readings.peak.get()));
        for c in 0..readings.channels() {
            out.push(reading(1 + c, readings.channel(c).expect("a channel")));
        }
    })
}
