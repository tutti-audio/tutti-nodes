//! [`StreamedClip`]: a clip over a source too long to keep in memory, and [`ClipFeeder`], which
//! loads its pages.

use crate::error::ClipError;
use crate::handle::{ClipHandle, Shared, SourceBounds, StreamedClipHandle};
use crate::handle::{Prepared, Reach, Stored};
use crate::material::Paged;
use crate::processor::{AHEAD, Direct, Engine, Roll, prepares_for};
use crate::value::Streamed;
use crate::wanted::wanted;
use arc_lend::Publisher;
use core::fmt;
use core::ops::Range;
use std::num::NonZeroUsize;
use std::sync::Arc;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_sample::{ReadRate, SamplePoint};
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor, RenderConfig};
use tutti_nodes_control::Handoff;
use tutti_nodes_stream::tutti_dsp_paging::Refused;
use tutti_nodes_stream::{
    ClipSource, Fault, FeedError, Feeder, Filled as Sent, Pages, SourcePanicked, Wanted,
};
use tutti_rt_metrics::{Counter, Gauge, counter, gauge};
use tutti_rt_notify::Notifier;
use tutti_rt_seqlock::Generation;
use tutti_timeline::{Playback, Transport};
use tutti_units::{Beat, Frame, Losses, SampleRate, Samples, Seconds};

/// The output frames planned beyond the lookahead: what a node composes past its block, what it
/// runs on past a jump, and one more such piece.
const BEYOND: u64 = 3 * AHEAD as u64;

/// The places the transport names as ones it can jump to: the start of its loop, and a queued
/// start or seek.
const TARGETS: usize = 2;

/// A place playback can jump to, whose pages a [`ClipFeeder`] keeps loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Target {
    /// The start of the transport's loop.
    LoopStart,
    /// The beat of a queued start or seek.
    Jump,
    /// A beat of the app's own, given to [`StreamedClipHandle::set_cues`].
    Cue {
        /// The generation that `set_cues` returned for the list it is in.
        of: Generation,
        /// Its index in that list.
        place: usize,
    },
}

/// Whether a jump of playback to a beat would find its pages: what [`ClipFeeder::covers`]
/// answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cover {
    /// Every page its margin reads is in the node's slots or on its way there.
    Hit,
    /// A page its margin reads has not been sent.
    Miss,
    /// The clip does not sound within the margin from there.
    Silent,
}

/// What a node needs in its slots to be prepared for a stopped transport.
#[derive(Debug)]
pub(crate) struct Needed {
    pub(crate) transport: Arc<Transport>,
    /// The generation of the value.
    pub(crate) value: Generation,
    /// The source frames a play from the stopped beat reads first.
    pub(crate) spans: Box<[Range<Samples>]>,
}

/// The list of the app's cues, as the handle publishes it to the feeder.
#[derive(Debug)]
pub(crate) struct Cues {
    pub(crate) generation: Generation,
    pub(crate) beats: Box<[Beat]>,
}

/// Whether a [`Target`]'s pages are kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pin {
    /// Every page its margin reads is wanted and has a slot.
    Kept,
    /// Its margin reads more pages than there are slots left for targets, as under a time map
    /// with jumps within the margin, so none of them is kept for it.
    Refused(Refused),
    /// The clip does not sound within the margin from there.
    Silent,
}

/// What [`StreamedClip::new`] and [`StreamedClipHandle::fork`] give: the node, which goes into
/// the graph; its handle, which stays with what sets it; and its feeder, which goes to what loads
/// its pages.
pub type StreamedParts<F, T> = (StreamedClip<F>, StreamedClipHandle<F>, ClipFeeder<F, T>);

/// The room a streamed clip is built with, fixed for as long as it lives.
///
/// The default holds pages of 8192 frames, reads one second ahead, plays up to twice the
/// source's speed and has no cues.
///
/// At that, once a [`fill`](ClipFeeder::fill) has answered [`Filled::Ready`] and a block has
/// rendered, a clip of a stereo source in `f32` has at most 15 page buffers of 64 KiB, 0.9 MiB,
/// for what is about to sound, and none while it is further off than the lookahead. Each
/// [`Target`] where it sounds adds at most 8, 512 KiB: the loop's start while a loop is armed,
/// a queued jump, and each cue. While seeks come faster than pages load, the pages of places
/// left stay until a `fill` has nothing more to read, and a clip can have 31 buffers, and 8
/// more for each cue the capacity has room for.
///
/// The memory grows with the channels, the lookahead, the margin, the cues and the fastest
/// speed, up to the source's own pages and two more.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct StreamCapacity {
    /// The frames of a page, a power of two: what one [`fill`](ClipFeeder::fill) reads.
    pub page: NonZeroUsize,
    /// How far ahead of the playhead the source is read: finite, and zero or longer. One longer
    /// than the source needs keeps no more than the source's pages. A stretched clip plans as
    /// far ahead as its priming takes where this is shorter.
    pub lookahead: Seconds,
    /// How much is kept loaded from each [`Target`] on, so that playback can jump there without
    /// waiting and the feeder has that long to read what follows: finite, and zero or longer.
    pub margin: Seconds,
    /// How many cues [`StreamedClipHandle::set_cues`] takes at most. Each has slots for its
    /// margin, as the loop's start and a queued jump have.
    pub cues: usize,
    /// The fastest the clip is read, in source frames an output frame: a value that reads faster
    /// is refused.
    pub max_speed: ReadRate,
}

impl Default for StreamCapacity {
    fn default() -> Self {
        Self {
            page: NonZeroUsize::new(8192).unwrap_or(NonZeroUsize::MIN),
            lookahead: Seconds::new(1.0),
            margin: Seconds::new(0.5),
            cues: 0,
            max_speed: ReadRate::clamped(2.0),
        }
    }
}

impl StreamCapacity {
    /// The output frames planned ahead at `rate` output frames a second: the lookahead, the frames
    /// a node composes past its block and those it runs on past a jump.
    fn window(&self, rate: f64) -> u64 {
        let ahead = self.lookahead.get() * rate;
        (ahead.min(f64::from(u32::MAX)).ceil() as u64).saturating_add(BEYOND)
    }

    /// The output frames kept loaded from a target on: the margin, and the frames a node
    /// composes past the jump there and runs on past its block.
    fn kept(&self, rate: f64) -> u64 {
        let margin = self.margin.get() * rate;
        (margin.min(f64::from(u32::MAX)).ceil() as u64).saturating_add(BEYOND)
    }

    /// The slots kept for the targets: each has the pages its margin reads at the fastest speed,
    /// and one at each end for where it starts and what an interpolation reaches.
    fn pinned(&self, rate: f64, beside: usize) -> usize {
        let frames = (self.kept(rate) as f64 * self.max_speed.get()).ceil() as usize;
        let frames = frames.saturating_add(beside);
        frames
            .div_ceil(self.page.get())
            .saturating_add(2)
            .saturating_mul(TARGETS.saturating_add(self.cues))
    }

    /// The slots of the pages about to sound, for a `window` of output frames planned ahead.
    fn slots(&self, window: u64, beside: usize) -> NonZeroUsize {
        let frames = (window as f64 * self.max_speed.get()).ceil() as usize;
        let frames = frames.saturating_add(beside);
        // A span starts and ends part of the way through a page.
        NonZeroUsize::MIN.saturating_add(frames.div_ceil(self.page.get()))
    }
}

/// A clip of a source too long to keep in memory, placed on the transport as a
/// [`Clip`](crate::Clip) is and read by the same processor: with its pages in, it renders what a
/// memory clip of the same audio renders.
///
/// The source is read a page at a time by the [`ClipFeeder`], off the audio thread, which loads
/// what the transport will read within the capacity's lookahead: what follows the node while the
/// transport rolls, its loop, a queued start or seek and the jumps of the map with it, and what a
/// play would read while it is stopped. A clip further off than that holds no pages.
///
/// A frame is played only where its page is in, with those of the 64 frames after it: what plays
/// into a gap fades out ahead of it, and what arrives fades in. The frames silent for want of
/// pages are counted, as [`StreamedClipReadings::missing`](crate::StreamedClipReadings::missing)
/// reads them; those a fade is over are
/// not. A source that fails leaves the pages from there absent, and
/// [`ClipFeeder::fault`] says how it failed.
///
/// # Ports
///
/// One audio output of the [`ChannelMap`] given to [`new`](Self::new), which the source is as
/// wide as.
///
/// # Latency and idle
///
/// No latency. It reports idle once the fade is done, it is
/// [prepared](StreamedClipHandle::prepared) and the transport is stopped, or rolls with the clip
/// not about to sound within the [lookahead](StreamCapacity::lookahead), as [`Clip`](crate::Clip)
/// does with 64 frames. It wakes for a new transport or value, for pages that have arrived, and the
/// lookahead before its clip may sound, so that the feeder asks for its pages in time.
///
/// # Examples
///
/// ```
/// use tutti_buffers::{AudioBuf, ChannelMap};
/// use tutti_dsp_sample::SampleLayout;
/// use tutti_graph_node::testing::NodeRig;
/// use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
/// use tutti_nodes_clip::tutti_nodes_stream::MemorySource;
/// use tutti_nodes_clip::tutti_timeline::{Playback, Transport};
/// use tutti_nodes_clip::{ClipValue, Filled, Publisher, StreamCapacity, StreamedClip};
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
/// while matches!(feeder.fill()?, Filled::Read { .. }) {}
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
    /// Where the node is, which its processor writes.
    at: Gauge<u64>,
    /// The frames silent for want of pages, which its processor counts.
    missing: Counter<Losses>,
    notify: Publisher<Option<Notifier>>,
    needed: Publisher<Option<Needed>>,
    page: usize,
    /// The output frames the feeder plans ahead.
    window: u64,
}

impl<F: Float> StreamedClip<F> {
    /// The rate and the width of the node.
    #[cfg(feature = "fft")]
    pub(crate) fn shape(&self) -> (SampleRate, ChannelMap) {
        (self.shared.rate, self.shared.channels)
    }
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
    ) -> Result<StreamedParts<F, T>, ClipError> {
        Self::reading(config, channels, transport, source, capacity, None)
    }

    /// [`new`](Self::new) with room for what a vocoder of `reach` reads beside the path.
    pub(crate) fn reading<T: ClipSource<F>>(
        config: &RenderConfig,
        channels: ChannelMap,
        transport: &Publisher<Transport>,
        source: T,
        capacity: StreamCapacity,
        reach: Option<Reach>,
    ) -> Result<StreamedParts<F, T>, ClipError> {
        let spec = source.spec();
        let (audio, port) = (spec.channels.channels(), channels.channels());
        if audio != port {
            return Err(ClipError::Width { audio, port });
        }
        let session = config.sample_rate();
        if spec.sample_rate != session {
            return Err(ClipError::Rate {
                audio: spec.sample_rate,
                session,
            });
        }
        let lookahead = capacity.lookahead;
        if !(lookahead.get().is_finite() && lookahead.get() >= 0.0) {
            return Err(ClipError::Lookahead { lookahead });
        }
        let margin = capacity.margin;
        if !(margin.get().is_finite() && margin.get() >= 0.0) {
            return Err(ClipError::Margin { margin });
        }
        let frames = source.frames();
        let beside = reach.map_or(0, |reach| {
            let fastest = capacity.max_speed.get();
            let counts = reach.behind(fastest) + reach.ahead(fastest);
            usize::try_from(counts >> 32).unwrap_or(usize::MAX)
        });
        // A vocoder's priming waits for its pages, so they are planned as far ahead as it takes.
        let primes = reach.map_or(0, |reach| {
            (reach.lead + config.max_block().get()) as u64 + BEYOND
        });
        let window = capacity.window(session.get()).max(primes);
        let slots = capacity.slots(window, beside);
        let pinned = capacity.pinned(session.get(), beside);
        let (feeder, pages) = Feeder::new(source, capacity.page, slots, pinned)?;
        let (shared, handle) = ClipHandle::pair(config, channels, transport);
        // Each processor reopens the writer.
        let (_, at) = gauge(0);
        let (_, missing) = counter();
        let notify = Publisher::new(None);
        let cues = Publisher::new(Cues {
            generation: Generation::new(0),
            beats: Box::default(),
        });
        let needed = Publisher::new(None);
        let feeder = ClipFeeder {
            feeder,
            transport: shared.transport.clone(),
            values: shared.values.clone(),
            cues: cues.clone(),
            at: at.clone(),
            window,
            rate: session,
            spans: Vec::new(),
            window_of_spans: (None, 0),
            kept: capacity.kept(session.get()),
            needed: needed.clone(),
            first: 0,
            targets: Vec::new(),
            pins: Vec::new(),
            planned: None,
            covered: None,
            notify: notify.clone(),
        };
        let node = Self {
            shared,
            pages: Handoff::new(pages),
            at,
            missing: missing.clone(),
            notify,
            needed,
            page: capacity.page.get(),
            window,
        };
        let bounds = SourceBounds {
            frames,
            most: capacity.max_speed,
        };
        let handle = StreamedClipHandle::new(handle, bounds, capacity, missing, cues);
        Ok((node, handle, feeder))
    }
}

impl<F: Float + SamplePoint<F>> Node<F> for StreamedClip<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        self.prepare_with(cx, Direct)
    }
}

impl<F: Float + SamplePoint<F>> StreamedClip<F> {
    /// The declaration and the processor of a streamed clip that renders its sides by `engine`.
    pub(crate) fn prepare_with<E: Engine<F, Paged<F>>>(
        &mut self,
        cx: &mut PrepareContext<'_>,
        engine: E,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let (pages, at, page) = (&mut self.pages, &mut self.at, self.page);
        let window = self.window;
        let (missing, notify) = (&mut self.missing, &self.notify);
        let needed = &self.needed;
        self.shared.prepare(cx, engine, |cx| {
            let at = at.reopen().ok_or(ClipError::InUse)?;
            let missing = missing.reopen().ok_or(ClipError::InUse)?;
            let notify = cx.reader(notify);
            let needed = cx.reader(needed);
            // The pages go on as they are: the feeder's table of them stays true.
            let pages = pages.lend(|_| {}).map_err(|_| ClipError::InUse)?;
            Ok(Paged {
                pages,
                at,
                page,
                window,
                missing,
                notify,
                needed,
            })
        })
    }
}

/// What one [`ClipFeeder::fill`] did.
///
/// `within` is how long playback has, from where the node is, before it reaches output frames
/// whose pages were not all sent: what a caller that runs many feeders orders them by. It is zero
/// after a seek or a new value, until a `fill` answers [`Ready`](Self::Ready).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Filled {
    /// A page was sent, or a slot emptied. Call again.
    Read {
        /// The time left.
        within: Seconds,
    },
    /// A wanted page has no slot or no buffer until the node answers: a block must render.
    Waiting {
        /// The time left.
        within: Seconds,
    },
    /// Every page wanted has been sent. The node has them from its next block on.
    Ready {
        /// The generation of the value the pages were planned for.
        sent: Generation,
        /// The generation of the cues whose targets they include.
        cues_sent: Generation,
        /// The time left.
        within: Seconds,
        /// The first source frame that found no slot: the lookahead reads more places at once
        /// than the capacity has room for, as under a transport loop or a map with jumps a few
        /// pages apart. What is from there on is silent until it moves into the lookahead's
        /// reach.
        refused: Option<Refused>,
    },
}

/// Loads the pages of a [`StreamedClip`], off the audio thread.
///
/// The app runs it: it starts no thread, and each [`fill`](Self::fill) is one bounded step, at
/// most one page read. It reads the transport and the value the node reads, and where the node
/// is, so it needs no word of a seek or a `set`. It keeps its plan while the transport, the value
/// and the frames it covers are what they were, so the calls between two blocks plan once.
///
/// A wrap of the transport's loop cannot wait for a page, so the margin from the loop's start is
/// kept loaded while the loop is armed, and so are the margins from the beat of a queued start
/// or seek and from each of the app's cues: the [`Target`]s, which [`targets`](Self::targets)
/// reports. They have slots of their own, taken from nothing the read-ahead uses.
///
/// An offline render fills until [`Filled::Ready`] before each block, and has succeeded only if no
/// feeder faulted and
/// [`StreamedClipReadings::missing`](crate::StreamedClipReadings::missing) did not rise.
pub struct ClipFeeder<F: Float, T: ClipSource<F>> {
    feeder: Feeder<F, T>,
    transport: Publisher<Transport>,
    values: Publisher<Stored<F, Streamed>>,
    cues: Publisher<Cues>,
    /// Where the node is: see [`Paged`].
    at: Gauge<u64>,
    /// The output frames planned ahead.
    window: u64,
    rate: SampleRate,
    /// The source frames of the plan made last, in the order they are needed.
    spans: Vec<Range<Samples>>,
    /// The frame that plan starts at, where its spans depend on it, and how far it got from
    /// there.
    window_of_spans: (Option<u64>, u64),
    /// The output frames kept from a target on.
    kept: u64,
    /// What a stopped node needs to be prepared.
    needed: Publisher<Option<Needed>>,
    /// The spans of the plan made last that it needs: the first ones.
    first: usize,
    /// The source frames each target reads.
    targets: Vec<(Target, Vec<Range<Samples>>)>,
    /// What the last [`fill`](Self::fill) found of each.
    pins: Vec<(Target, Pin)>,
    /// What was planned from last.
    planned: Option<Planned>,
    /// The output frame up to which everything wanted has been sent, under `planned`.
    covered: Option<u64>,
    /// Who the node tells of missing frames.
    notify: Publisher<Option<Notifier>>,
}

/// What a [`ClipFeeder`] plans from.
struct Planned {
    transport: Arc<Transport>,
    /// Whether it was stopped where the node was.
    stopped: bool,
    /// The changes of the transport that had come where the node was.
    changes: u64,
    value: Generation,
    cues: Generation,
}

impl<F: Float, T: ClipSource<F>> fmt::Debug for ClipFeeder<F, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.feeder.fmt(f)
    }
}

impl<F: Float, T: ClipSource<F>> ClipFeeder<F, T> {
    /// Lists the targets of `transport` for a node at `from` and those of `cues`, the most urgent
    /// first, and the source frames `clip` reads from each.
    fn aim(
        &mut self,
        transport: &Transport,
        clip: Option<&Prepared<F, Streamed>>,
        cues: &Cues,
        from: Frame,
    ) {
        self.targets.clear();
        let Some(clip) = clip.filter(|_| transport.sample_rate() == self.rate) else {
            return;
        };
        let now = transport.at(from);
        let loop_start = now
            .loop_region()
            .map(|region| (Target::LoopStart, now, region.start()));
        // The first queued change that starts the transport or moves it while it rolls.
        let end = Frame::new(u64::MAX);
        let jump = transport
            .spans(from..end)
            .find(|(_, then)| Roll::of(then).is_some_and(|roll| Some(roll) != Roll::of(now)))
            .map(|(span, then)| (Target::Jump, then, then.position_at(span.start).beat));
        let of = cues.generation;
        let cues = cues
            .beats
            .iter()
            .enumerate()
            .map(|(place, beat)| (Target::Cue { of, place }, now, *beat));
        for (target, then, beat) in [loop_start, jump].into_iter().flatten().chain(cues) {
            self.targets
                .push((target, self.margin_from(then, clip, beat)));
        }
    }

    /// The source frames `clip` reads in the margin from `beat`: what plays from there, as a
    /// transport that had just come to it. Empty for a beat that is not finite.
    fn margin_from(
        &self,
        transport: &Transport,
        clip: &Prepared<F, Streamed>,
        beat: Beat,
    ) -> Vec<Range<Samples>> {
        let since = Frame::ZERO;
        let playing = Playback::Playing { since, from: beat };
        let mut spans = Vec::new();
        if let Ok(there) = transport.clone().with_playback(playing) {
            wanted(&there, clip, 0..self.kept, &mut spans);
        }
        spans
    }

    /// Whether playback that jumped to `beat` now would find what it reads in the margin from
    /// there, under the transport and the value the handle and the app have set: from what
    /// [`fill`](Self::fill) has sent, wherever it was sent for. A [`Target`] that is
    /// [kept](Pin::Kept) is a [`Cover::Hit`] once a `fill` has answered [`Filled::Ready`].
    ///
    /// It is the margin's reading, as [`targets`](Self::targets) is: what follows the margin is
    /// the lookahead's to load. A beat that is not finite is [`Cover::Silent`]. The node has a
    /// page that was sent once it has rendered a block.
    #[must_use]
    pub fn covers(&self, beat: Beat) -> Cover {
        let transport = self.transport.current();
        let value = self.values.current();
        let spans = match value.clip.as_ref() {
            Some(clip) if transport.sample_rate() == self.rate => {
                self.margin_from(transport.at(self.node()), clip, beat)
            }
            _ => Vec::new(),
        };
        if spans.is_empty() {
            Cover::Silent
        } else if spans.into_iter().all(|span| self.feeder.sent(span)) {
            Cover::Hit
        } else {
            Cover::Miss
        }
    }

    /// Fills `self.spans` with what the node reads from the output frame `from` on, and returns
    /// the frame the plan got to.
    fn plan(
        &mut self,
        transport: &Transport,
        clip: Option<&Prepared<F, Streamed>>,
        from: u64,
    ) -> u64 {
        self.spans.clear();
        self.first = 0;
        let to = from.saturating_add(self.window);
        let Some(clip) = clip.filter(|_| transport.sample_rate() == self.rate) else {
            return to;
        };
        // What a play would read is planned as though a transport that stays stopped played from
        // `since`. Its beat is finite, so it can.
        let play = |now: &Transport, since: Frame| {
            let from = now.position_at(since).beat;
            let playing = Playback::Playing { since, from };
            now.clone().with_playback(playing).ok()
        };
        let next = prepares_for(transport, Frame::new(from));
        // What a stopped transport's play reads first is planned first: the margin from its place,
        // or the lookahead where that is shorter. The node is prepared once it has it.
        if transport.at(Frame::new(from)).roll_frame().is_none() {
            let since = next
                .roll_frame()
                .map_or(from, |frame| frame.get().max(from));
            let first = since..since.saturating_add(self.kept.min(self.window));
            match next.roll_frame() {
                Some(_) => wanted(next, clip, first, &mut self.spans),
                None => play(next, Frame::new(from))
                    .map_or(to, |rolls| wanted(&rolls, clip, first, &mut self.spans)),
            };
        }
        self.first = self.spans.len();
        for (span, now) in transport.spans(Frame::new(from)..Frame::new(to)) {
            let (start, end) = (span.start.get(), span.end.get());
            if now.roll_frame().is_some() {
                let reached = wanted(now, clip, start..end, &mut self.spans);
                if reached < end {
                    return reached;
                }
            } else if prepares_for(transport, span.start).roll_frame().is_none() {
                // It stays stopped.
                let last = transport.at(Frame::new(u64::MAX));
                return play(last, span.start)
                    .map_or(to, |rolls| wanted(&rolls, clip, start..to, &mut self.spans));
            }
        }
        to
    }

    /// The output frame the node is at.
    fn node(&self) -> Frame {
        Frame::new(self.at.get().saturating_sub(1))
    }

    /// One step towards having what the lookahead reads in the node's slots: at most one page
    /// read and sent.
    ///
    /// Call it again at once while it answers [`Filled::Read`]. At [`Filled::Ready`] come back
    /// after a while: a quarter of the lookahead keeps a rolling transport fed, and the interval
    /// is also how long a seek or a new value can go unnoticed, silent where its pages are not
    /// loaded. At [`Filled::Waiting`] nothing is read until the node has rendered a block, which
    /// gives back what it replaced: call again after a block's time. A node that is not being
    /// rendered never does.
    ///
    /// # Errors
    ///
    /// [`FeedError`], as [`Feeder::fill`] gives it.
    pub fn fill(&mut self) -> Result<Filled, FeedError> {
        let transport = self.transport.current();
        let value = self.values.current();
        let cues = self.cues.current();
        let node = self.node();
        let now = transport.at(node);
        let stopped = now.roll_frame().is_none();
        let same = self.planned.as_ref().is_some_and(|planned| {
            Arc::ptr_eq(&planned.transport, &transport)
                && planned.value == value.generation
                && planned.stopped == stopped
        });
        if !same {
            self.covered = None;
        }
        // New cues, and a queued change that has come, change the targets and nothing of what is about
        // to sound.
        let changes = now.change_count();
        let cued =
            |planned: &Planned| planned.cues == cues.generation && planned.changes == changes;
        if !same || !self.planned.as_ref().is_some_and(cued) {
            self.aim(&transport, value.clip.as_ref(), &cues, node);
        }
        // While the transport rolls the node says where it is.
        let from = match now.playback() {
            Playback::Playing { since, .. } => node.max(since).get(),
            Playback::Stopped { .. } => node.get(),
        };
        // The plan is kept while the transport, the value and the window stay. Stopped with
        // nothing queued, it reads the same from any frame.
        let start = (!stopped || now.next_change().is_some()).then_some(from);
        if !same || self.window_of_spans.0 != start {
            let to = self.plan(&transport, value.clip.as_ref(), from);
            self.window_of_spans = (start, to - from);
        }
        if !same && stopped {
            self.needed.publish(Some(Needed {
                transport: Arc::clone(&transport),
                value: value.generation,
                spans: self.spans[..self.first].into(),
            }));
        }
        let to = from.saturating_add(self.window_of_spans.1);
        self.planned = Some(Planned {
            transport,
            stopped,
            changes,
            value: value.generation,
            cues: cues.generation,
        });
        let mut spans = Wanted::new(&self.spans);
        let mut targets: Vec<_> = self
            .targets
            .iter()
            .map(|(_, spans)| Wanted::new(spans))
            .collect();
        let sent = self.feeder.fill(&mut spans, &mut targets)?;
        let refused = spans.refused;
        self.pins.clear();
        self.pins
            .extend(self.targets.iter().zip(&targets).map(|((target, _), got)| {
                let pin = match got.refused {
                    _ if got.spans.is_empty() => Pin::Silent,
                    Some(refused) => Pin::Refused(refused),
                    None => Pin::Kept,
                };
                (*target, pin)
            }));
        if sent == Sent::Ready && refused.is_none() {
            // The last of the window is what a node is past its block by.
            self.covered = Some(to.saturating_sub(BEYOND));
        }
        let left = self.covered.map_or(0, |end| end.saturating_sub(from));
        let within = Seconds::new(left as f64 / self.rate.get());
        Ok(match sent {
            Sent::More => Filled::Read { within },
            Sent::Waiting => Filled::Waiting { within },
            Sent::Ready => Filled::Ready {
                sent: value.generation,
                cues_sent: cues.generation,
                within,
                refused,
            },
        })
    }

    /// Has the node notify `notifier` after each block with a frame silent for want of pages, for
    /// an app that would rather be woken than call [`fill`](Self::fill) more often. It is late by
    /// that block at the least: after a seek or a `set` of its own, an app calls `fill` at once.
    #[must_use]
    pub fn with_notify(self, notifier: Notifier) -> Self {
        self.notify.publish(Some(notifier));
        self
    }

    /// How the source failed, while it stands: every [`fill`](Self::fill) answers
    /// [`FeedError::Faulted`] until [`retry`](Self::retry).
    #[must_use]
    pub fn fault(&self) -> Option<&Fault<T::Error>> {
        self.feeder.fault()
    }

    /// As [`Feeder::retry`].
    ///
    /// # Errors
    ///
    /// [`SourcePanicked`] after a panic, which stands for good.
    pub fn retry(&mut self) -> Result<(), SourcePanicked> {
        self.feeder.retry()
    }

    /// Each target planned for, and whether its pages are kept, as of the last
    /// [`fill`](Self::fill).
    ///
    /// A `fill` reads at most one page, in this order: what is about to sound, then the targets
    /// as they are listed here: the loop's start, the queued jump, and the cues in the order of
    /// the app's list. A target's pages are in the node once [`Filled::Ready`] has been answered
    /// and a block has rendered. The slots for targets go in the same order, so that where they
    /// run out, the targets listed first are the ones kept.
    #[must_use]
    pub fn targets(&self) -> &[(Target, Pin)] {
        &self.pins
    }

    /// The page buffers alive now, as [`Feeder::buffers`] counts them: none, once the node has
    /// answered, for a clip further off than the lookahead that sounds at no [`Target`].
    #[must_use]
    pub fn buffers(&self) -> usize {
        self.feeder.buffers()
    }
}
