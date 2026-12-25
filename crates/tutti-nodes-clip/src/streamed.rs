//! [`StreamedClip`]: a clip over a source too long to keep in memory, and [`ClipFeeder`], which
//! loads its pages.

use crate::error::ClipError;
use crate::handle::{ClipHandle, Shared, SourceBounds, StreamedClipHandle};
use crate::material::Paged;
use crate::value::Streamed;
use arc_lend::Publisher;
use core::fmt;
use std::num::NonZeroUsize;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_sample::{ReadRate, SamplePoint};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor, RenderConfig};
use tutti_nodes_control::Handoff;
use tutti_nodes_stream::{ClipSource, FeedError, Feeder, Filled, Pages, Wanted};
use tutti_timeline::Transport;
use tutti_units::{Samples, Seconds};

/// The frames read ahead beyond the lookahead: what a node composes past its block, what it looks
/// ahead for a jump, and the reach of an interpolation.
const BEYOND: usize = 256;

/// The room a streamed clip is built with, fixed for as long as it lives.
///
/// The default holds pages of 8192 frames, reads one second ahead and plays up to twice the
/// source's speed. At that a clip of a stereo source in `f32` keeps at most 15 pages, 0.9 MiB.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamCapacity {
    /// The frames of a page, a power of two: what one [`fill`](ClipFeeder::fill) reads.
    pub page: NonZeroUsize,
    /// How far ahead of the playhead the source is read.
    pub lookahead: Seconds,
    /// The fastest the clip is read, in source frames an output frame: a value that reads faster
    /// is refused.
    pub max_speed: ReadRate,
}

impl Default for StreamCapacity {
    fn default() -> Self {
        Self {
            page: NonZeroUsize::new(8192).unwrap_or(NonZeroUsize::MIN),
            lookahead: Seconds::new(1.0),
            max_speed: ReadRate::clamped(2.0),
        }
    }
}

impl StreamCapacity {
    /// The slots of the pages about to sound, at `rate` output frames a second.
    fn slots(&self, rate: f64) -> NonZeroUsize {
        // A lookahead that is not a finite positive one reads no further than what is beyond it.
        let ahead = (self.lookahead.get() * rate * self.max_speed.get()).max(0.0);
        let frames = (ahead.min(f64::from(u32::MAX)).ceil() as usize).saturating_add(BEYOND);
        // A span starts and ends part of the way through a page.
        NonZeroUsize::MIN.saturating_add(frames.div_ceil(self.page.get()))
    }
}

/// A clip of a source too long to keep in memory, placed on the transport as a
/// [`Clip`](crate::Clip) is and read by the same processor: with its pages in, it renders what a
/// memory clip of the same audio renders.
///
/// The source is read a page at a time by the [`ClipFeeder`], off the audio thread. A frame whose
/// page is not in is silent.
///
/// # Ports
///
/// One audio output of the [`ChannelMap`] given to [`new`](Self::new), which the source is as
/// wide as.
///
/// # Latency and idle
///
/// No latency. It reports idle once the transport is stopped and the fade is done, and wakes for
/// a new transport or value and for pages that have arrived.
///
/// # Examples
///
/// ```
/// use tutti_buffers::{AudioBuf, ChannelMap};
/// use tutti_dsp_sample::SampleLayout;
/// use tutti_graph_node::testing::NodeRig;
/// use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
/// use tutti_nodes_clip::tutti_nodes_stream::{Filled, MemorySource};
/// use tutti_nodes_clip::tutti_timeline::{Playback, Transport};
/// use tutti_nodes_clip::{ClipValue, Publisher, StreamCapacity, StreamedClip};
/// use tutti_tempo::TempoMap;
/// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
///
/// let config = RenderConfig::default();
/// let transport = Transport::new(
///     TempoMap::constant(Bpm::new(120.0).unwrap()),
///     Default::default(),
///     SampleRate::HZ_48000,
///     Samples::new(512),
/// )
/// .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })?;
/// let transport = Publisher::new(transport);
///
/// // A source in memory stands in for a decoder over a file.
/// let file = AudioBuf::from_mono(SampleRate::HZ_48000, &[0.5f32; 100]);
/// let source = MemorySource::new(file);
/// let (mut clip, mut handle, mut feeder) = StreamedClip::<f32>::new(
///     &config,
///     ChannelMap::MONO,
///     &transport,
///     source,
///     StreamCapacity::default(),
/// )?;
/// let layout = SampleLayout::new(Samples::new(100))?;
/// handle.set(ClipValue::streamed(layout, Beat::ZERO))?;
/// // Off the audio thread, one page at a time.
/// while feeder.fill()? == Filled::More {}
///
/// let mut rig = NodeRig::prepare(&mut clip, config)?;
/// rig.run(Samples::new(16), OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO))?;
/// let [port] = rig.declaration().audio_outputs().indices()?;
/// assert_eq!(rig.audio_output(port).plane(0)[..2], [0.5, 0.5]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct StreamedClip<F: Float> {
    shared: Shared<F, Streamed>,
    /// The node's pages, lent to one processor at a time.
    pages: Handoff<Pages<F>>,
}

impl<F: Float> fmt::Debug for StreamedClip<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamedClip")
            .field("rate", &self.shared.rate)
            .field("channels", &self.shared.channels)
            .finish_non_exhaustive()
    }
}

impl<F: Float> StreamedClip<F> {
    /// A clip node of `source` with an output of `channels`, for a graph at the rate of `config`,
    /// that follows the transport published through `transport`; its handle; and the feeder that
    /// loads its pages, which the app runs.
    ///
    /// # Errors
    ///
    /// [`ClipError`]: a source of another width than `channels` or another rate than the
    /// configuration's, which is converted first, and a source that cannot be paged with
    /// `capacity`.
    pub fn new<T: ClipSource<F>>(
        config: &RenderConfig,
        channels: ChannelMap,
        transport: &Publisher<Transport>,
        source: T,
        capacity: StreamCapacity,
    ) -> Result<(Self, StreamedClipHandle<F>, ClipFeeder<F, T>), ClipError> {
        let spec = source.spec();
        let (audio, port) = (spec.channels.channels(), channels.channels());
        if audio != port {
            return Err(ClipError::Width { audio, port });
        }
        let session = config.sample_rate();
        if spec.rate != session {
            return Err(ClipError::Rate {
                audio: spec.rate,
                session,
            });
        }
        let frames = source.frames();
        let slots = capacity.slots(session.get());
        let (feeder, pages) = Feeder::new(source, capacity.page, slots, 0)?;
        let (shared, handle) = ClipHandle::pair(config, channels, transport);
        let node = Self {
            shared,
            pages: Handoff::new(pages),
        };
        let bounds = SourceBounds {
            frames,
            most: capacity.max_speed,
        };
        let handle = StreamedClipHandle::new(handle, bounds);
        Ok((node, handle, ClipFeeder { feeder }))
    }
}

impl<F: Float + SamplePoint<F>> Node<F> for StreamedClip<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let pages = &mut self.pages;
        self.shared.prepare(cx, || {
            // The pages go on as they are: the feeder's table of them stays true.
            let pages = pages.lend(|_| {}).map_err(|_| ClipError::InUse)?;
            Ok(Paged { pages })
        })
    }
}

/// Loads the pages of a [`StreamedClip`], off the audio thread.
///
/// The app runs it: it starts no thread, and each [`fill`](Self::fill) is one bounded step.
pub struct ClipFeeder<F: Float, T: ClipSource<F>> {
    feeder: Feeder<F, T>,
}

impl<F: Float, T: ClipSource<F>> fmt::Debug for ClipFeeder<F, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.feeder.fmt(f)
    }
}

impl<F: Float, T: ClipSource<F>> ClipFeeder<F, T> {
    /// One step: at most one page read and sent. It wants the whole source, as far as the slots
    /// go.
    ///
    /// # Errors
    ///
    /// [`FeedError`], as [`Feeder::fill`] gives it.
    pub fn fill(&mut self) -> Result<Filled, FeedError> {
        let whole = [Samples::ZERO..self.feeder.frames()];
        self.feeder.fill(&mut Wanted::new(&whole), &mut [])
    }
}
