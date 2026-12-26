//! The audio tap: a node that copies its input into a queue.

use crate::Pull;
use rtrb::{Consumer, Producer, RingBuffer};
use std::fmt;
use std::sync::atomic::{Ordering, fence};
use tutti_buffers::{ChannelCount, ChannelMap, Float, PlanesMut};
use tutti_graph_node::{
    AudioInput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::Handoff;
use tutti_rt_metrics::{Counter, CounterWriter, counter};
use tutti_rt_slot::SlotReceiver;
use tutti_units::{Frame, Losses, Samples};

/// How many breaks in a recording the tap can note before you read past them.
///
/// The tap notes where a run of consecutive frames starts. A new run starts after frames are lost
/// or after the output frame jumps. When 64 such notes are waiting to be read, a block that needs
/// one more is lost whole, and counted.
pub const MARKS: usize = 64;

/// Where a span starts: its first frame is the `first_accepted`th frame the tap accepted, and comes
/// out at output frame `frame`. The tap has lost `lost_before` frames before it, of all it was
/// given.
#[derive(Clone, Copy, Debug)]
struct Mark {
    first_accepted: u64,
    frame: Frame,
    lost_before: u64,
}

/// A recorder: copies the audio wired into it to a queue that your program reads.
///
/// Wire it beside the signal you want, such as whatever feeds the speaker. It has no output, so it
/// changes nothing that is heard. To record events instead of sound, use
/// [`EventTap`](crate::EventTap).
///
/// Make the queue longer than the longest pause between your reads: one second of frames is a
/// safe start. A *frame* is one sample of each channel.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the signal, with the channels given to [`new`](Self::new) |
///
/// It has no audio output.
///
/// # What is recorded
///
/// Each frame is copied with its output frame, the position at which the graph plays it.
///
/// When the queue has no room for a whole block, the oldest frames that fit are taken and the rest
/// are lost. The loss is counted in [`AudioTapReader::losses`]. The [`Span`] that comes after
/// them says how many they were.
///
/// A jump of the output frame, as after a seek, starts a new span too. Skipped frames are not
/// counted as [`lost`](Span::lost), only in the [`gap`](Span::gap).
///
/// # Latency, tail and idle
///
/// The tap adds no latency and has no tail. It never rests, since a skipped block would be an
/// unmarked hole in the recording.
///
/// # Preparing it again
///
/// A graph may prepare a node more than once. Preparing fails while the processor from the earlier
/// time is still alive. After it is gone, the new one writes to the same queue, and the reader
/// carries on.
///
/// # Examples
///
/// A queue with room for 4 frames gets a block of 6, here by running the node alone, without a
/// graph:
///
/// ```
/// use tutti_buffers::{ChannelMap, PlanesBuf};
/// use tutti_nodes_tap::{AudioTap, Pull};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (mut tap, mut reader) = AudioTap::<f32>::new(ChannelMap::MONO, Samples::new(4));
///
/// let mut rig = NodeRig::prepare(&mut tap, RenderConfig::default())?;
/// let [signal] = rig.declaration().audio_inputs().indices()?;
/// rig.audio_input_mut(signal).plane_mut(0)[..6].copy_from_slice(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(6), start)?;
///
/// let mut buffer = PlanesBuf::<f32>::zero(reader.channels(), Samples::new(8));
/// let Pull::Ready(span) = reader.pull(buffer.as_planes_mut()) else {
///     panic!("four frames were recorded");
/// };
/// assert_eq!(span.start, Frame::ZERO);
/// assert_eq!(buffer.as_planes().plane(0)[..span.frames.get()], [1.0, 2.0, 3.0, 4.0]);
/// assert_eq!(reader.losses().lost, 2);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// The [crate page](crate#examples) records a graph while it plays.
pub struct AudioTap<F: Float> {
    map: ChannelMap,
    writer: Handoff<Writer<F>>,
}

impl<F: Float> fmt::Debug for AudioTap<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AudioTap")
            .field("map", &self.map)
            .finish_non_exhaustive()
    }
}

impl<F: Float> AudioTap<F> {
    /// Creates a tap for a signal with the channels of `map`, and its reader.
    ///
    /// The queue holds `capacity` frames, and at least one.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_tap::AudioTap;
    /// use tutti_units::{Samples, SampleRate, Seconds};
    ///
    /// // Room for two seconds of stereo.
    /// let two_seconds = Seconds::new(2.0).to_samples_ceil(SampleRate::HZ_48000);
    /// let (_node, reader) = AudioTap::<f32>::new(ChannelMap::STEREO, two_seconds);
    /// assert_eq!(reader.channels().count(), 2);
    /// assert_eq!(reader.available(), Samples::ZERO);
    /// ```
    #[must_use]
    pub fn new(map: ChannelMap, capacity: Samples) -> (Self, AudioTapReader<F>) {
        let channels = map.channels();
        let frames = capacity.get().max(1);
        let (samples, drain) = RingBuffer::new(channels.interleaved_len(Samples::new(frames)));
        let (marks, drain_marks) = RingBuffer::new(MARKS);
        let (lost, losses) = counter::<Losses>();
        let writer = Writer {
            channels,
            samples,
            marks,
            lost,
            written: 0,
            lost_count: 0,
            marked_lost: 0,
            next: None,
        };
        let reader = AudioTapReader {
            channels,
            samples: drain,
            marks: drain_marks,
            losses,
            read: 0,
            pending: None,
            stamp: None,
            stamp_lost: 0,
            read_lost: 0,
            previous_end: None,
        };
        (
            Self {
                map,
                writer: Handoff::new(writer),
            },
            reader,
        )
    }
}

impl<F: Float> Node<F> for AudioTap<F> {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let slot = self
            .writer
            .lend(|writer| writer.next = None)
            .map_err(PrepareError::failed)?;
        let mut ports = Declaration::new();
        let input = ports.audio_input(self.map);
        Ok((ports, Box::new(Tap { input, slot })))
    }
}

/// The writing end of the ring of an [`AudioTap`].
struct Writer<F: Float> {
    channels: ChannelCount,
    samples: Producer<F>,
    marks: Producer<Mark>,
    lost: CounterWriter<Losses>,
    /// The frames accepted so far.
    written: u64,
    /// The frames lost so far.
    lost_count: u64,
    /// How many of them the last mark counts.
    marked_lost: u64,
    /// The output frame the next accepted frame continues, or `None` before the first.
    next: Option<Frame>,
}

struct Tap<F: Float> {
    input: AudioInput,
    slot: SlotReceiver<Writer<F>>,
}

impl<F: Float> Processor<F> for Tap<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let Some(w) = self.slot.receive(|_| {}, |_, _| {}) else {
            return;
        };
        let frames = io.block_frames().get();
        let start = io.output_frame();
        let input = io.audio_input(self.input);
        let channels = w.channels.count();
        let mut take = frames.min(w.samples.slots() / channels);
        // Frames can be lost with no jump to show for it, if the output frame jumps back as far.
        if take > 0 && (w.next != Some(start) || w.marked_lost != w.lost_count) {
            let mark = Mark {
                first_accepted: w.written,
                frame: start,
                lost_before: w.lost_count,
            };
            if w.marks.push(mark).is_ok() {
                w.marked_lost = w.lost_count;
            } else {
                take = 0;
            }
        }
        if take > 0
            && let Ok(chunk) = w.samples.write_chunk_uninit(take * channels)
        {
            let planes = input.slice(..take);
            chunk.fill_from_iter(
                (0..take).flat_map(|frame| {
                    (0..channels).map(move |channel| planes.plane(channel)[frame])
                }),
            );
            w.written += take as u64;
            w.next = Some(start + Samples::new(take));
        } else {
            take = 0;
        }
        if take < frames {
            let lost = (frames - take) as u64;
            w.lost_count += lost;
            // Whoever reads this count finds the frames accepted before the loss in the queue.
            fence(Ordering::Release);
            w.lost.add(Losses::lost(lost));
        }
    }
}

/// Frames that follow each other without a break, read by one call to [`AudioTapReader::pull`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Span {
    /// The output frame of the first frame read.
    pub start: Frame,
    /// How many frames were written into the buffer.
    pub frames: Samples,
    /// How much further on this span starts than the previous one ended.
    ///
    /// Frames in between were [lost](Self::lost), or skipped by a jump ahead. It is zero for the
    /// first span, and for one that starts where the previous one ended, or before that.
    pub gap: Samples,
    /// How many frames were lost to a full queue between the previous span and this one.
    ///
    /// Those of all spans read so far add up to [`AudioTapReader::losses`], less the frames lost
    /// after the last span. If the output frame jumped too, it can be more or less than the
    /// [`gap`](Self::gap).
    pub lost: Samples,
}

/// The reading end of an [`AudioTap`]. No call on it waits.
pub struct AudioTapReader<F: Float> {
    channels: ChannelCount,
    samples: Consumer<F>,
    marks: Consumer<Mark>,
    losses: Counter<Losses>,
    /// The frames read so far.
    read: u64,
    /// The next mark not yet reached.
    pending: Option<Mark>,
    /// The output frame of the next frame to read, once a mark has been reached.
    stamp: Option<Frame>,
    /// The frames lost before that one.
    stamp_lost: u64,
    /// How many of them the spans read so far count.
    read_lost: u64,
    /// The output frame after the last frame read.
    previous_end: Option<Frame>,
}

impl<F: Float> fmt::Debug for AudioTapReader<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AudioTapReader")
            .field("channels", &self.channels)
            .field("read", &self.read)
            .finish_non_exhaustive()
    }
}

impl<F: Float> AudioTapReader<F> {
    /// Returns the number of channels recorded, which a buffer given to [`pull`](Self::pull) must
    /// have.
    #[must_use]
    pub const fn channels(&self) -> ChannelCount {
        self.channels
    }

    /// Returns how many frames were lost to a full queue since the tap was made.
    ///
    /// The count is in the `lost` field, only grows, and is not reset by reading it.
    #[must_use]
    pub fn losses(&self) -> Losses {
        self.losses.get()
    }

    /// Returns how many frames are waiting in the queue.
    #[must_use]
    pub fn available(&self) -> Samples {
        self.channels.from_interleaved_len(self.samples.slots())
    }

    /// Moves the oldest recorded frames into `into`, and says where they belong.
    ///
    /// It fills at most the length of `into`, and stops at a break in the recording, so one
    /// [`Span`] never crosses a hole. Call it until it stops returning [`Pull::Ready`]. The rest of
    /// `into` is left as it was, and an `into` of no frames gets [`Pull::Starved`].
    ///
    /// # Panics
    ///
    /// Panics if `into` does not have the tap's [`channels`](Self::channels).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::{ChannelMap, PlanesBuf};
    /// use tutti_nodes_tap::{AudioTap, Pull};
    /// use tutti_units::Samples;
    ///
    /// let (tap, mut reader) = AudioTap::<f32>::new(ChannelMap::MONO, Samples::new(64));
    /// let mut buffer = PlanesBuf::<f32>::zero(reader.channels(), Samples::new(16));
    ///
    /// // Nothing has been played through the tap yet.
    /// assert_eq!(reader.pull(buffer.as_planes_mut()), Pull::Starved);
    /// drop(tap);
    /// assert_eq!(reader.pull(buffer.as_planes_mut()), Pull::Ended);
    /// ```
    pub fn pull(&mut self, mut into: PlanesMut<'_, F>) -> Pull<Span> {
        assert_eq!(
            into.channels(),
            self.channels,
            "the buffer has the width of the tap"
        );
        // Marks are read after the frames are counted: the writer notes a span before it commits
        // its frames, so a counted frame has its mark.
        // A tap gone is read before the frames are counted, so frames written before it went are
        // counted.
        let abandoned = self.samples.is_abandoned();
        let available = self.available().get();
        if self.pending.is_none() {
            self.pending = self.marks.pop().ok();
        }
        if available == 0 {
            return if abandoned {
                Pull::Ended
            } else {
                Pull::Starved
            };
        }
        while let Some(mark) = self.pending
            && mark.first_accepted == self.read
        {
            self.stamp = Some(mark.frame);
            self.stamp_lost = mark.lost_before;
            self.pending = self.marks.pop().ok();
        }
        let Some(start) = self.stamp else {
            return Pull::Starved;
        };
        let to_mark = self.pending.map_or(u64::MAX, |mark| {
            mark.first_accepted.saturating_sub(self.read)
        });
        let take = available
            .min(into.frames().get())
            .min(usize::try_from(to_mark).unwrap_or(usize::MAX));
        if take == 0 {
            return Pull::Starved;
        }
        let channels = self.channels.count();
        if let Ok(chunk) = self.samples.read_chunk(take * channels) {
            let (head, tail) = chunk.as_slices();
            let mut values = head.iter().chain(tail);
            for frame in 0..take {
                for channel in 0..channels {
                    if let Some(&value) = values.next() {
                        into.plane_mut(channel)[frame] = value;
                    }
                }
            }
            chunk.commit_all();
        }
        let gap = self.previous_end.map_or(Samples::ZERO, |end| {
            Samples::new(start.get().saturating_sub(end.get()) as usize)
        });
        let frames = Samples::new(take);
        self.read += take as u64;
        self.stamp = Some(start + frames);
        self.previous_end = self.stamp;
        let lost = Samples::new((self.stamp_lost - self.read_lost) as usize);
        self.read_lost = self.stamp_lost;
        Pull::Ready(Span {
            start,
            frames,
            gap,
            lost,
        })
    }
}
