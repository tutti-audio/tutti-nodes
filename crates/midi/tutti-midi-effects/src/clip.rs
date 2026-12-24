//! [`ClipTimeline`]: a clip's timeline as a [`ClipPlayer`](crate::ClipPlayer) reads it.

use alloc::boxed::Box;
use core::error::Error;
use core::fmt;

use tutti_midi_file::{clip, smf};
use tutti_ump::{Message, Ump};
use tutti_units::Beat;

/// The packets of a `tutti-midi-file` timeline, checked and put in order: what a
/// [`ClipPlayer`](crate::ClipPlayer) plays and what an app publishes to it.
///
/// It is made from the timeline of a [`Clip`](tutti_midi_file::Clip)
/// ([`clip::Timeline`]) or of a Standard MIDI File's sequence
/// ([`smf::timeline::Timeline`]), and nothing in it changes. A timeline is not published as it
/// is, because its packets are a public `Vec`: nothing keeps them in the order of their beats,
/// which the player searches, nor finite, nor few enough to read on the audio thread after a
/// seek. Its `unknown` and `dropped` events are not played.
///
/// To place a clip later in the song, add the beat it stands at to each packet's beat first.
///
/// ```
/// use tutti_midi_effects::ClipTimeline;
/// use tutti_midi_effects::tutti_midi_file::clip::Timeline;
/// use tutti_ump::Ump;
/// use tutti_units::Beat;
///
/// let on = Ump::masked([0x2090_3C64, 0, 0, 0]);
/// let off = Ump::masked([0x2080_3C40, 0, 0, 0]);
/// let mut timeline = Timeline::default();
/// timeline.packets = vec![(Beat::new(1.0), off), (Beat::ZERO, on)];
/// let clip = ClipTimeline::try_from(&timeline)?;
/// assert_eq!(clip.packets(), [(Beat::ZERO, on), (Beat::new(1.0), off)]);
/// # Ok::<(), tutti_midi_effects::ClipTimelineError>(())
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClipTimeline {
    packets: Box<[(Beat, Ump)]>,
    /// Whether its Channel Voice messages are of the MIDI 1.0 Protocol, none of 2.0.
    midi1: bool,
}

impl ClipTimeline {
    /// The most packets of one clip. A seek reads the packets before the new position on the
    /// audio thread, so this bounds it.
    pub const CAPACITY: usize = 1 << 16;

    /// The packets, in the order they are played.
    #[must_use]
    pub fn packets(&self) -> &[(Beat, Ump)] {
        &self.packets
    }

    pub(crate) fn is_midi1(&self) -> bool {
        self.midi1
    }

    /// `packets` in the order of their beats; those of one beat keep their order, so a Note Off
    /// before a Note On of its key stays before it.
    fn ordered(packets: &[(Beat, Ump)]) -> Result<Self, ClipTimelineError> {
        if packets.len() > Self::CAPACITY {
            return Err(ClipTimelineError::TooLong);
        }
        if let Some(&(beat, _)) = packets.iter().find(|e| !e.0.get().is_finite()) {
            return Err(ClipTimelineError::NotFinite(beat));
        }
        let mut packets: Box<[(Beat, Ump)]> = packets.into();
        packets.sort_by(|a, b| a.0.get().total_cmp(&b.0.get()));
        let protocol = |packet: &Ump| match packet.decode() {
            Ok(Message::Midi1ChannelVoice(..)) => Some(true),
            Ok(Message::Midi2ChannelVoice(..)) => Some(false),
            _ => None,
        };
        let midi1 = packets.iter().any(|e| protocol(&e.1) == Some(true))
            && !packets.iter().any(|e| protocol(&e.1) == Some(false));
        Ok(Self { packets, midi1 })
    }
}

impl TryFrom<&clip::Timeline> for ClipTimeline {
    type Error = ClipTimelineError;

    fn try_from(timeline: &clip::Timeline) -> Result<Self, Self::Error> {
        Self::ordered(&timeline.packets)
    }
}

impl TryFrom<&smf::timeline::Timeline> for ClipTimeline {
    type Error = ClipTimelineError;

    fn try_from(timeline: &smf::timeline::Timeline) -> Result<Self, Self::Error> {
        Self::ordered(&timeline.packets)
    }
}

/// Why a timeline is no [`ClipTimeline`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ClipTimelineError {
    /// A packet's beat is NaN or infinite.
    NotFinite(Beat),
    /// There are more than [`ClipTimeline::CAPACITY`] packets.
    TooLong,
}

impl fmt::Display for ClipTimelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFinite(beat) => {
                write!(f, "a clip packet's beat must be finite, not {}", beat.get())
            }
            Self::TooLong => write!(f, "a clip holds at most {} packets", ClipTimeline::CAPACITY),
        }
    }
}

impl Error for ClipTimelineError {}
