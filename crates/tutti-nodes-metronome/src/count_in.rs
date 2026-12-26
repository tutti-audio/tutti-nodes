//! The bars counted before the song starts.

use core::num::NonZeroU32;
use tutti_dsp_synthesis::ClickKind;
use tutti_timeline::Transport;
use tutti_units::{Frame, Samples};

/// Bars of clicks that lead into the start of the song.
///
/// Give one to the metronome through [`MetronomeControls::count_in`](crate::MetronomeControls),
/// then start the transport playing on the frame [`play_at`](Self::play_at). The clicks end one
/// beat before it, so the first beat of the song follows in time.
///
/// The count keeps the tempo and meter of the beat the song starts from. Every bar counted is
/// whole, with a loud click on its first beat, even if the song starts in the middle of a bar.
///
/// Clicks before `play_at` sound only while the transport is not moving. From the frame it plays,
/// the clicks are the song's. If it never starts, the clicks stop at `play_at`.
///
/// # Examples
///
/// Two bars before the song starts:
///
/// ```
/// use core::num::NonZeroU32;
/// use tutti_nodes_metronome::tutti_timeline::{At, Command, Transport};
/// use tutti_nodes_metronome::{CountIn, Metronome, TransportPublisher};
/// use tutti_tempo::TempoMap;
/// use tutti_units::{Bpm, Frame, SampleRate, Samples};
///
/// let transport = Transport::new(
///     TempoMap::constant(Bpm::new(120.0).unwrap()),
///     Default::default(), // 4/4
///     SampleRate::HZ_48000,
///     Samples::new(512),
/// );
/// let bars = NonZeroU32::new(2).unwrap();
/// // Two bars of 4/4 at 120 BPM take four seconds.
/// let length = CountIn::length(&transport, bars).unwrap();
/// assert_eq!(length, Samples::new(192_000));
///
/// let mut song = TransportPublisher::new(transport);
/// let (_node, controls) = Metronome::<f32>::new(song.source());
/// let now = Frame::new(1_000); // the next frame to be rendered
/// let play_at = Frame::new(now.get() + length.get() as u64);
/// controls.count_in.set(Some(CountIn { play_at, bars }));
/// song.command(Command::Play { at: At::Frame(play_at) }, now)?;
/// # Ok::<(), tutti_nodes_metronome::tutti_timeline::CommandError>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CountIn {
    /// The frame of the graph's output on which you start the transport.
    pub play_at: Frame,
    /// The number of bars to count.
    pub bars: NonZeroU32,
}

/// The beats of a count-in under a transport.
struct Count {
    /// The frames of a beat, a fraction of one included.
    span: f64,
    per_bar: u64,
    total: u64,
}

impl Count {
    /// `None` for a tempo too slow or a beat too short to have a finite count of frames.
    fn new(transport: &Transport, bars: NonZeroU32) -> Option<Self> {
        // The stopped beat, or the one playback is to start from: the same at frame 0.
        let start = transport.position_at(Frame::ZERO);
        let signature = transport.meter_map().signature_at(start.beat);
        let fpb = start.tempo.to_frames_per_beat(transport.sample_rate())?;
        let span = fpb.to_frames(signature.beat_length());
        let per_bar = u64::from(signature.beats_per_bar().get());
        (span > 0.0 && span.is_finite()).then_some(Self {
            span,
            per_bar,
            total: per_bar * u64::from(bars.get()),
        })
    }

    /// The frames from the beat `before` beats ahead of the start to the start: a beat falls on
    /// the first frame at or after its place.
    fn frames_before(&self, before: u64) -> u64 {
        (before as f64 * self.span).floor() as u64
    }
}

impl CountIn {
    /// Returns the time `bars` of count-in take under `transport`, in frames.
    ///
    /// It is the time from the first click to [`play_at`](Self::play_at). Returns `None` for a
    /// tempo too slow for the count to be a number of frames. See [`CountIn`] for an example.
    #[must_use]
    pub fn length(transport: &Transport, bars: NonZeroU32) -> Option<Samples> {
        let count = Count::new(transport, bars)?;
        let frames = count.frames_before(count.total);
        usize::try_from(frames).ok().map(Samples::new)
    }

    /// Calls `on_beat` for each frame of `first..end` on which a beat of the count falls, in
    /// order. At most one beat a frame, so a call makes at most `end - first` turns.
    pub(crate) fn beats(
        self,
        transport: &Transport,
        first: Frame,
        end: Frame,
        on_beat: &mut impl FnMut(Frame, ClickKind),
    ) {
        let Some(count) = Count::new(transport, self.bars) else {
            return;
        };
        let play_at = self.play_at.get();
        let mut from = first.get();
        while from < end.get().min(play_at) {
            // The earliest beat at or after `from`: the most beats ahead of the start whose
            // frames do not pass those left.
            let left = play_at - from;
            let most = ((left + 1) as f64 / count.span).ceil() as u64;
            let before = most.saturating_sub(1).min(count.total);
            let frame = play_at - count.frames_before(before).min(left);
            if before == 0 || frame >= end.get() {
                return;
            }
            let kind = if (count.total - before) % count.per_bar == 0 {
                ClickKind::Accent
            } else {
                ClickKind::Normal
            };
            on_beat(Frame::new(frame), kind);
            from = frame + 1;
        }
    }
}
