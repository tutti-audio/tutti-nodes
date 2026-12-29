//! The audio tap: a node that copies its input into a queue.

use crate::Pull;
use rtrb::{Consumer, Producer, RingBuffer};
use std::fmt;
use std::sync::atomic::{Ordering, fence};
use tutti_buffers::{ChannelCount, ChannelMap, Float, PlanesMut};
use tutti_graph_controls::Handoff;
use tutti_graph_node::{
    AudioInput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_rt_metrics::{Counter, CounterWriter, Gauge, GaugeWriter, counter, gauge};
use tutti_rt_slot::SlotReceiver;
use tutti_units::{Frame, Samples};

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
/// unmarked gap in the recording.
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
/// assert_eq!(reader.losses().get(), 2);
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
        let (lost, losses) = counter::<Samples>();
        let (block_end, last_block_end) = gauge(0);
        let writer = Writer {
            channels,
            samples,
            marks,
            lost,
            block_end,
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
            last_block_end,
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
    lost: CounterWriter<Samples>,
    /// The output frame after the last block, whether it was accepted or lost.
    block_end: GaugeWriter<u64>,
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
            w.lost.add(Samples::new(lost as usize));
        }
        // After the block's frames: whoever reads this finds them in the queue.
        w.block_end.set((start + Samples::new(frames)).get());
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

/// What one call to [`AudioTapReader::read_from`] wrote.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TapRead {
    /// How many frames were written into the buffer, from its start.
    pub frames: Samples,
    /// How many of them are silence, because the tap has no sound for their output frames: lost
    /// to a full queue, skipped by a jump of the output frame, or before the first block that the
    /// tap recorded.
    pub lost: Samples,
}

/// The reading end of an [`AudioTap`]. No call on it waits.
pub struct AudioTapReader<F: Float> {
    channels: ChannelCount,
    samples: Consumer<F>,
    marks: Consumer<Mark>,
    losses: Counter<Samples>,
    /// The output frame after the tap's last block.
    last_block_end: Gauge<u64>,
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
    /// The count only grows, and is not reset by reading it.
    #[must_use]
    pub fn losses(&self) -> Samples {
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
    /// [`Span`] never crosses a gap. Call it until it stops returning [`Pull::Ready`]. The rest of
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
        // A tap gone is read before the frames are counted, so frames written before it went are
        // counted.
        let is_closed = self.is_closed();
        let Some(next) = self.next_recorded_span() else {
            return if is_closed && self.available().is_zero() {
                Pull::Ended
            } else {
                Pull::Starved
            };
        };
        let take = next.frames.min(into.frames().get());
        if take == 0 {
            return Pull::Starved;
        }
        let start = next.start;
        self.copy_queued_frames(&mut into, 0, take);
        let gap = self.previous_end.map_or(Samples::ZERO, |end| {
            Samples::new(start.get().saturating_sub(end.get()) as usize)
        });
        let frames = Samples::new(take);
        let lost = Samples::new((self.stamp_lost - self.read_lost) as usize);
        self.count_dequeued_frames(start, take);
        Pull::Ready(Span {
            start,
            frames,
            gap,
            lost,
        })
    }

    /// Writes the recording from output frame `from` on into `into`, leaving no frame out: the
    /// first frame of `into` is frame `from`, and where the tap has no sound there is silence.
    ///
    /// This is the call for a recording that must stay in its place, such as one written to a
    /// file beside other tracks. Call it with where you got to, which is `from` plus
    /// [`TapRead::frames`], until it stops returning [`Pull::Ready`].
    ///
    /// It returns [`Pull::Starved`] while nothing is known about frame `from` yet, and
    /// [`Pull::Ended`] once the tap is gone and nothing from `from` on is left. Frames that it has
    /// gone past are dropped: a later call that asks for them gets silence. The frames of `into`
    /// past [`TapRead::frames`] are left as they were.
    ///
    /// Where the output frame goes back, as after a plugin in the graph loses latency, the frames
    /// for an output frame that was read already are dropped.
    ///
    /// # Panics
    ///
    /// Panics if `into` does not have the tap's [`channels`](Self::channels).
    ///
    /// # Examples
    ///
    /// A queue with room for 4 frames gets a block of 6 and then, after it was read, one of 2. The
    /// 2 frames that did not fit are silence:
    ///
    /// ```
    /// use tutti_buffers::{ChannelMap, PlanesBuf};
    /// use tutti_nodes_tap::{AudioTap, TapRead, Pull};
    /// use tutti_units::{Frame, Samples};
    /// # use tutti_graph_node::testing::NodeRig;
    /// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
    /// # let at = |frame| OutputFrame::new(frame, Alignment::ZERO, Arrival::ZERO);
    ///
    /// let (mut tap, mut reader) = AudioTap::<f32>::new(ChannelMap::MONO, Samples::new(4));
    /// let mut rig = NodeRig::prepare(&mut tap, RenderConfig::default())?;
    /// let [signal] = rig.declaration().audio_inputs().indices()?;
    /// let mut buffer = PlanesBuf::<f32>::zero(reader.channels(), Samples::new(16));
    /// let mut next = Frame::ZERO;
    ///
    /// rig.audio_input_mut(signal).plane_mut(0)[..6].fill(1.0);
    /// rig.run(Samples::new(6), at(Frame::ZERO))?;
    /// let Pull::Ready(read) = reader.read_from(next, buffer.as_planes_mut()) else {
    ///     panic!("six frames are known");
    /// };
    /// assert_eq!(read, TapRead { frames: Samples::new(6), lost: Samples::new(2) });
    /// assert_eq!(buffer.as_planes().plane(0)[..6], [1.0, 1.0, 1.0, 1.0, 0.0, 0.0]);
    /// next += read.frames;
    ///
    /// rig.run(Samples::new(2), at(next))?;
    /// let Pull::Ready(read) = reader.read_from(next, buffer.as_planes_mut()) else {
    ///     panic!("two more frames were recorded");
    /// };
    /// assert_eq!(read, TapRead { frames: Samples::new(2), lost: Samples::ZERO });
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn read_from(&mut self, from: Frame, mut into: PlanesMut<'_, F>) -> Pull<TapRead> {
        assert_eq!(
            into.channels(),
            self.channels,
            "the buffer has the width of the tap"
        );
        let capacity = into.frames().get();
        let is_closed = self.is_closed();
        let mut filled = 0;
        let mut lost = 0;
        while filled < capacity {
            let at = from + Samples::new(filled);
            // Read before the queue: the frames of a block that ends by here are in it, or lost.
            let last_block_end = Frame::new(self.last_block_end.get());
            let room = capacity - filled;
            let Some(next) = self.next_recorded_span() else {
                // The queue is empty, so what the tap heard and is not read yet was lost. The
                // count of lost frames does not say where: the output frame may have gone back.
                if self.previous_end.is_some() {
                    let silent = frames_between(at, last_block_end).min(room);
                    write_silence(&mut into, filled, silent);
                    filled += silent;
                    lost += silent;
                }
                break;
            };
            if next.start < at {
                let behind = frames_between(next.start, at).min(next.frames);
                self.drop_queued_frames(behind);
                self.count_dequeued_frames(next.start, behind);
            } else if next.start > at {
                let silent = frames_between(at, next.start).min(room);
                write_silence(&mut into, filled, silent);
                filled += silent;
                lost += silent;
            } else {
                let take = next.frames.min(room);
                self.copy_queued_frames(&mut into, filled, take);
                self.count_dequeued_frames(next.start, take);
                filled += take;
            }
        }
        if filled > 0 {
            Pull::Ready(TapRead {
                frames: Samples::new(filled),
                lost: Samples::new(lost),
            })
        } else if capacity > 0 && is_closed && self.available().is_zero() {
            Pull::Ended
        } else {
            Pull::Starved
        }
    }

    /// Drops the recorded frames before output frame `frame`, so that the queue does not fill
    /// while you wait to know where a recording starts. They are not counted as lost.
    ///
    /// It stops at the first frame in the queue that is at `frame` or later, so what was recorded
    /// after that one stays, also where the output frame has gone back.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_nodes_tap::AudioTap;
    /// use tutti_units::{Frame, Samples};
    /// # use tutti_graph_node::testing::NodeRig;
    /// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
    ///
    /// let (mut tap, mut reader) = AudioTap::<f32>::new(ChannelMap::MONO, Samples::new(64));
    /// let mut rig = NodeRig::prepare(&mut tap, RenderConfig::default())?;
    /// # let at = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
    /// rig.run(Samples::new(8), at)?;
    ///
    /// reader.discard_before(Frame::new(6));
    /// assert_eq!(reader.first_frame(), Some(Frame::new(6)));
    /// assert_eq!(reader.available(), Samples::new(2));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn discard_before(&mut self, frame: Frame) {
        while let Some(next) = self.next_recorded_span()
            && next.start < frame
        {
            let before = frames_between(next.start, frame).min(next.frames);
            self.drop_queued_frames(before);
            self.count_dequeued_frames(next.start, before);
        }
    }

    /// Returns the output frame of the oldest frame waiting in the queue, such as to start a
    /// recording with what the tap has.
    ///
    /// It takes nothing out of the queue. While you wait for sound to begin, go on reading, or the
    /// queue fills and the newest frames are lost.
    #[must_use]
    pub fn first_frame(&mut self) -> Option<Frame> {
        self.next_recorded_span().map(|next| next.start)
    }

    /// Returns whether the tap's node no longer exists, so that nothing more is recorded. What
    /// was recorded before can still be read.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        let is_closed = self.samples.is_abandoned();
        // `is_abandoned` is a relaxed load: with this, what was written before the tap went is
        // seen by whoever reads next.
        fence(Ordering::Acquire);
        is_closed
    }

    /// Returns the frames at the front of the queue that follow each other, or `None` if there is
    /// none.
    fn next_recorded_span(&mut self) -> Option<RecordedSpan> {
        // Marks are read after the frames are counted: the writer notes a span before it commits
        // its frames, so a counted frame has its mark.
        let available = self.available().get();
        if self.pending.is_none() {
            self.pending = self.marks.pop().ok();
        }
        if available == 0 {
            return None;
        }
        while let Some(mark) = self.pending
            && mark.first_accepted == self.read
        {
            self.stamp = Some(mark.frame);
            self.stamp_lost = mark.lost_before;
            self.pending = self.marks.pop().ok();
        }
        let start = self.stamp?;
        let to_mark = self.pending.map_or(u64::MAX, |mark| {
            mark.first_accepted.saturating_sub(self.read)
        });
        let frames = available.min(usize::try_from(to_mark).unwrap_or(usize::MAX));
        (frames > 0).then_some(RecordedSpan { start, frames })
    }

    /// Takes `frames` out of the queue into `into`, at `offset`. They must be there.
    fn copy_queued_frames(&mut self, into: &mut PlanesMut<'_, F>, offset: usize, frames: usize) {
        let channels = self.channels.count();
        if let Ok(chunk) = self.samples.read_chunk(frames * channels) {
            let (head, tail) = chunk.as_slices();
            let mut values = head.iter().chain(tail);
            for frame in offset..offset + frames {
                for channel in 0..channels {
                    if let Some(&value) = values.next() {
                        into.plane_mut(channel)[frame] = value;
                    }
                }
            }
            chunk.commit_all();
        }
    }

    /// Drops `frames` from the queue. They must be there.
    fn drop_queued_frames(&mut self, frames: usize) {
        if let Ok(chunk) = self.samples.read_chunk(frames * self.channels.count()) {
            chunk.commit_all();
        }
    }

    /// Counts `frames` that left the queue, of which the first was at output frame `start`.
    fn count_dequeued_frames(&mut self, start: Frame, frames: usize) {
        self.read += frames as u64;
        let end = start + Samples::new(frames);
        self.stamp = Some(end);
        self.previous_end = Some(end);
        self.read_lost = self.stamp_lost;
    }
}

/// Frames at the front of the queue, without a break.
#[derive(Clone, Copy)]
struct RecordedSpan {
    /// The output frame of the first.
    start: Frame,
    frames: usize,
}

/// How far `end` is past `start`, or 0 if it is not.
fn frames_between(start: Frame, end: Frame) -> usize {
    usize::try_from(end.get().saturating_sub(start.get())).unwrap_or(usize::MAX)
}

fn write_silence<F: Float>(into: &mut PlanesMut<'_, F>, offset: usize, frames: usize) {
    for channel in 0..into.channels().count() {
        into.plane_mut(channel)[offset..offset + frames].fill(F::default());
    }
}
