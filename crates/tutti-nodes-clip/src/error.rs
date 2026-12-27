//! [`ClipError`].

use tutti_buffers::ChannelCount;
use tutti_dsp_sample::{BandLimitError, LayoutError, ReadRate};
use tutti_nodes_stream::tutti_dsp_paging::ShapeError;
use tutti_units::{BeatDuration, SampleRate, SampleSpan, Samples, Seconds};

/// Why a clip was refused, by [`ClipHandle::set`](crate::ClipHandle::set) or
/// [`check`](crate::ClipHandle::check), a [fork](crate::ClipHandle::fork), a streamed clip's
/// constructor or `prepare`. A refused value changes nothing.
#[derive(Clone, Copy, Debug, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ClipError {
    /// The audio has another width than the node's port, which is fixed at `prepare`.
    #[error("audio of {audio:?} cannot play on a port of {port:?}")]
    Width {
        /// The audio's width.
        audio: ChannelCount,
        /// The port's.
        port: ChannelCount,
    },
    /// The audio is not at the session's rate. Convert it first.
    #[error("audio at {audio:?} cannot play in a session at {session:?}")]
    Rate {
        /// The audio's rate.
        audio: SampleRate,
        /// The session's.
        session: SampleRate,
    },
    /// The transport published is at another rate than the node was built for.
    #[error("the transport is at {transport:?} and the session at {session:?}")]
    TransportRate {
        /// The transport's rate.
        transport: SampleRate,
        /// The session's.
        session: SampleRate,
    },
    /// The layout itself is not possible, for example because the audio is empty or too long.
    ///
    /// [`set`](crate::ClipHandle::set) does not return this. It is for a program that makes the
    /// [`SampleLayout`](tutti_dsp_sample::SampleLayout) as a part of setting the clip.
    #[error("the layout is not possible: {0}")]
    InvalidLayout(#[from] LayoutError),
    /// The layout is of a sample of another length than the audio.
    #[error("a layout of {layout} frames does not fit audio of {audio}")]
    Layout {
        /// The length the layout was built for.
        layout: Samples,
        /// The audio's.
        audio: Samples,
    },
    /// The layout's loop ends on a release, and nothing releases a clip.
    #[error("a clip has no release to end an until-release loop")]
    UntilRelease,
    /// The start is not a finite beat.
    #[error("the start of a clip is a finite beat")]
    Start,
    /// The length is not above zero and finite.
    #[error("a clip cannot be {length:?} long")]
    Length {
        /// The length given.
        length: BeatDuration,
    },
    /// The gain is not a finite one.
    #[error("the gain of a clip is finite")]
    Gain,
    /// A fade's length is not finite and zero or longer.
    #[error("a fade cannot be {length:?} long")]
    FadeLength {
        /// The length given.
        length: Seconds,
    },
    /// A fade-out on a clip with no length, which has no end to fade to.
    #[error("a clip with no length has no end to fade out to")]
    FadeOutWithoutEnd,
    /// A segment of the time map reads at a speed outside
    /// [`ReadRate`]'s range, or, for a stretched clip, outside a quarter to four.
    #[error("segment {segment} of the time map reads {rate} source frames a frame")]
    Speed {
        /// The segment, counted from 0.
        segment: usize,
        /// The source frames it reads for each output frame.
        rate: f64,
    },
    /// A segment of the time map lasts less than 64 output frames.
    #[error("segment {segment} of the time map lasts {frames:?} frames, under 64")]
    ShortSegment {
        /// The segment, counted from 0.
        segment: usize,
        /// The output frames it lasts.
        frames: SampleSpan,
    },
    /// A speed above what a streamed clip's capacity reads at.
    #[error("a speed of {speed} is above the {most:?} the streamed clip has room for")]
    Capacity {
        /// The fastest speed of the value.
        speed: f64,
        /// The capacity's.
        most: ReadRate,
    },
    /// A streamed clip's lookahead is not finite and zero or longer.
    #[error("a streamed clip cannot read {lookahead:?} ahead")]
    Lookahead {
        /// The lookahead given.
        lookahead: Seconds,
    },
    /// A fork was given a source of another length than the clip's.
    #[error("a source of {frames:?} frames is not the one of {expected:?} the clip plays")]
    OtherSource {
        /// The frames of the source given.
        frames: Samples,
        /// The frames of the clip's source.
        expected: Samples,
    },
    /// A streamed clip's margin is not finite and zero or longer.
    #[error("a streamed clip cannot keep {margin:?} of a target loaded")]
    Margin {
        /// The margin given.
        margin: Seconds,
    },
    /// More cues than a streamed clip's capacity has room for.
    #[error("{cues} cues are more than the {most} the streamed clip has room for")]
    Cues {
        /// The cues given.
        cues: usize,
        /// The capacity's.
        most: usize,
    },
    /// A cue is not a finite beat.
    #[error("cue {place} is not a finite beat")]
    Cue {
        /// Its index in the list.
        place: usize,
    },
    /// The source cannot be paged.
    #[error("the source cannot be paged: {0}")]
    Pages(#[from] ShapeError),
    /// The sinc kernel of the clip's speed could not be built.
    #[error("the sinc of a clip could not be built: {0}")]
    BandLimit(#[from] BandLimitError),
    /// A vocoder's hop is over a quarter of its window, which cannot follow a speed of four.
    #[cfg(feature = "fft")]
    #[error("a hop of {hop} frames is over a quarter of a window of {window}")]
    Hop {
        /// The hop of the geometry.
        hop: Samples,
        /// Its window's length.
        window: Samples,
    },
    /// `prepare` was given another rate than the node was built for.
    #[error("a clip built for {built:?} cannot be prepared at {prepared:?}")]
    PreparedRate {
        /// The rate `prepare` was given.
        prepared: SampleRate,
        /// The rate of the configuration the node was built with.
        built: SampleRate,
    },
    /// `prepare` was called while the processor of an earlier `prepare` is alive.
    #[error("a clip has one processor at a time, and one is still alive")]
    InUse,
}
