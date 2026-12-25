//! The audio tap: a node that copies its input into a ring.

use crate::Pull;
use rtrb::{Consumer, Producer, RingBuffer};
use std::fmt;
use tutti_buffers::{ChannelCount, ChannelMap, Float, PlanesMut};
use tutti_graph_node::{
    AudioInput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::Handoff;
use tutti_rt_metrics::{Counter, CounterWriter, counter};
use tutti_rt_slot::SlotReceiver;
use tutti_units::{Frame, Losses, Samples};

/// The spans the ring of a tap holds at once: a span is frames at consecutive output
/// frames, and a new one starts after a loss or a jump of the output frame.
///
/// A block that would start a span the ring has no room to note is lost whole and counted.
pub const MARKS: usize = 64;

/// Where a span starts: its first frame is the `first_accepted`th frame the tap accepted, and comes out at
/// output frame `frame`.
#[derive(Clone, Copy, Debug)]
struct Mark {
    first_accepted: u64,
    frame: Frame,
}

/// A tap over audio: the node that copies its input into a ring and has no output, and the
/// reader that drains the ring.
///
/// The recorder of a session is this node: every frame it copies is stamped with the output frame
/// it comes out at, so a recording lands where it was played, and what the ring refused is a gap
/// the reader reports.
///
/// # Ports
///
/// The declaration is one audio input, of the [`ChannelMap`] given to [`new`](Self::new), and
/// nothing else.
///
/// # What the ring holds
///
/// Every block's frames are copied in, interleaved, with the output frame the block starts at
/// ([`Io::output_frame`]). A ring with room for fewer frames than a block holds takes the block's
/// oldest frames and refuses the newest: the frames of the block from the one that does not fit
/// to its last are lost, counted in [`AudioTapReader::losses`] as `lost` frames. The block after
/// them starts a new span, so the reader sees a gap of exactly the frames lost. A jump of the
/// output frame (a seek) also starts a new span.
///
/// # Latency, tail and idle
///
/// The tap adds no latency. It never reports idle: a block the renderer skipped would be a hole in
/// the recording that nothing marks, and nothing in the ring can wake a skipped tap.
///
/// A tap has one processor at a time: `prepare` is refused while the processor of an earlier
/// `prepare` is alive. Once that processor drops, `prepare` hands the same rings to a new one, the
/// reader goes on, and the first frames of the new processor start a new span.
///
/// # Example
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_tap::AudioTap;
/// use tutti_units::Samples;
///
/// let (mut tap, reader) = AudioTap::<f32>::new(ChannelMap::STEREO, Samples::new(4096));
/// let (declaration, _processor) = prepare_alone(&mut tap, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_inputs().len(), 1);
/// assert_eq!(declaration.audio_outputs().len(), 0);
/// assert_eq!(reader.channels().count(), 2);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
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
    /// A tap over `map` whose ring holds `capacity` frames (at least one), and the reader of it.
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
        if take > 0 && w.next != Some(start) {
            let mark = Mark {
                first_accepted: w.written,
                frame: start,
            };
            if w.marks.push(mark).is_err() {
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
            w.lost.add(Losses::lost((frames - take) as u64));
        }
    }
}

/// A stretch of frames read from an [`AudioTapReader`], at consecutive output frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Span {
    /// The output frame of the span's first frame.
    pub start: Frame,
    /// The frames written into the buffer.
    pub frames: Samples,
    /// The output frames between the end of the span before and `start`: the frames the ring
    /// refused or a jump skipped. Zero for the first span and for one that continues the last.
    pub gap: Samples,
}

/// The reading end of the ring of an [`AudioTap`]; its reads never wait.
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
    /// The width of the tap, which `into` of [`pull`](Self::pull) has.
    #[must_use]
    pub const fn channels(&self) -> ChannelCount {
        self.channels
    }

    /// The frames refused by the full ring since the tap was made, as `lost`: cumulative, never
    /// reset by a read.
    #[must_use]
    pub fn losses(&self) -> Losses {
        self.losses.get()
    }

    /// The frames in the ring now, which a read of a buffer that long takes in one or more spans.
    #[must_use]
    pub fn available(&self) -> Samples {
        self.channels.from_interleaved_len(self.samples.slots())
    }

    /// Copies the oldest frames of the ring into `into`, as many as it has room for and as the
    /// ring holds up to the end of one span, and answers where they come out.
    ///
    /// A span never crosses a gap: a read that reaches one stops there, and the next read starts
    /// the span after it, with the gap in [`Span::gap`]. The frames of `into` past the span are
    /// left as they were.
    ///
    /// # Panics
    ///
    /// If `into` has not the tap's [`channels`](Self::channels).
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
        Pull::Ready(Span { start, frames, gap })
    }
}
