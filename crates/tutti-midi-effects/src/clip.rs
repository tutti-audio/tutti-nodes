//! [`ClipTimeline`]: a clip's timeline as a [`ClipPlayer`](crate::ClipPlayer) reads it.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::error::Error;
use core::fmt;

use tutti_general_midi::receiver::Modes;
use tutti_midi_file::{clip, smf};
use tutti_midi1::channel_voice;
use tutti_ump::midi2::ChannelVoice;
use tutti_ump::{Form, Message, Ump};
use tutti_units::Beat;

use crate::index::Index;
use crate::reading::default_modes;

/// The packets of a clip, checked and put in order: what a [`ClipPlayer`](crate::ClipPlayer) plays.
///
/// A *clip* is a part of a song, with each packet placed on a beat. Make one from the timeline of a
/// [`Clip`](tutti_midi_file::Clip) ([`clip::Timeline`]) or of a Standard MIDI File's sequence
/// ([`smf::timeline::Timeline`]). Nothing in it changes, and a clone shares its packets and copies
/// none. Its `unknown` and `dropped` events are not played.
///
/// The packets of one System Exclusive message stand together, each on the beat of its first
/// one, wherever the timeline had them. So the whole message goes out on one frame, and no edge of
/// a clip and no jump of the song cuts it. A message the timeline does not end is left as it is.
///
/// A file's timeline is not played as it is, because its packets are a public `Vec`. Nothing keeps
/// them in the order of their beats, which the player searches, or finite, or few enough to read on
/// the audio thread after a seek.
///
/// To place a clip later in the song, first add the beat it stands at to each packet's beat.
///
/// # Making one costs time
///
/// Making one also works out what a player needs to jump in it: the Groups it uses, what its
/// messages set, and at places along it the status they give. So a jump reads a bounded number of
/// events. That allocates, and for a long clip takes time in proportion to it. Make a clip off the
/// audio thread.
///
/// # Examples
///
/// The packets come out in the order of their beats:
///
/// ```
/// use tutti_midi_effects::ClipTimeline;
/// use tutti_midi_effects::tutti_midi_file::clip::Timeline;
/// use tutti_units::Beat;
/// # use tutti_ump::Ump;
/// # // A MIDI 1.0 Note On and Note Off of channel 1.
/// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
/// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
///
/// let mut timeline = Timeline::default();
/// timeline.packets = vec![(Beat::new(1.0), off(60)), (Beat::ZERO, on(60))];
/// let clip = ClipTimeline::try_from(&timeline)?;
/// assert_eq!(clip.packets(), [(Beat::ZERO, on(60)), (Beat::new(1.0), off(60))]);
/// # Ok::<(), tutti_midi_effects::ClipTimelineError>(())
/// ```
#[derive(Clone, Default)]
pub struct ClipTimeline {
    packets: Arc<[(Beat, Ump)]>,
    /// The places in `packets` of those a chase reads, all but the notes' own: a seek finds
    /// where to read to by a search of these.
    chased: Arc<[u32]>,
    /// Whether its Channel Voice messages are of the MIDI 1.0 Protocol, none of 2.0.
    midi1: bool,
    /// Worked out of the packets.
    index: Arc<Index>,
}

impl fmt::Debug for ClipTimeline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClipTimeline")
            .field("packets", &self.packets)
            .finish_non_exhaustive()
    }
}

/// Two timelines are equal when they have the same packets and are made for the same
/// [modes](Self::modes).
impl PartialEq for ClipTimeline {
    fn eq(&self, other: &Self) -> bool {
        // A clone shares its packets, and needs none of them read.
        self.modes() == other.modes()
            && (Arc::ptr_eq(&self.packets, &other.packets) || self.packets == other.packets)
    }
}

impl ClipTimeline {
    /// The most packets of one clip.
    ///
    /// A seek reads the packets before the new position on the audio thread,
    /// [`ClipPlayer::CHASE_STEPS`](crate::ClipPlayer::CHASE_STEPS) steps of it a call, so this
    /// bounds the calls a seek takes.
    pub const CAPACITY: usize = 1 << 16;

    /// Returns the clip worked out for players of `modes`
    /// ([`ClipPlayer::with_modes`](crate::ClipPlayer::with_modes)). It allocates.
    ///
    /// A clip is made with what a jump in it reads, a few states of a receiver along it, and
    /// those hold for one [`Modes`]: a General MIDI 2
    /// device and nothing else, unless given here. A player of other modes plays the clip
    /// rightly all the same, but reads it from its start at each jump, which in a long clip
    /// takes more calls.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::ClipTimeline;
    /// use tutti_midi_effects::tutti_general_midi::receiver::{InitializedMode, Modes};
    /// use tutti_midi_effects::tutti_midi1::receiver::PedalsAndModes;
    ///
    /// let own = Modes::Own(InitializedMode::PLAIN, PedalsAndModes::Keep);
    /// let clip = ClipTimeline::default().with_modes(own);
    /// assert!(clip.packets().is_empty());
    /// ```
    #[must_use]
    pub fn with_modes(mut self, modes: Modes) -> Self {
        let read: Vec<Ump> = self
            .chased
            .iter()
            .map(|&place| self.packets[place as usize].1)
            .collect();
        self.index = Arc::new(Index::new(&read, modes));
        self
    }

    /// Returns the modes the clip is made for: those given [`with_modes`](Self::with_modes).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::ClipTimeline;
    /// use tutti_midi_effects::tutti_general_midi::receiver::{InitializedMode, Modes};
    /// use tutti_midi_effects::tutti_midi1::receiver::PedalsAndModes;
    ///
    /// let own = Modes::Own(InitializedMode::PLAIN, PedalsAndModes::Keep);
    /// let clip = ClipTimeline::default();
    /// assert_ne!(clip.modes(), own);
    /// assert_eq!(clip.with_modes(own).modes(), own);
    /// ```
    #[must_use]
    pub fn modes(&self) -> Modes {
        self.index.modes
    }

    /// Returns the packets, in the order they are played.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::ClipTimeline;
    ///
    /// assert!(ClipTimeline::default().packets().is_empty());
    /// assert_eq!(ClipTimeline::CAPACITY, 65_536);
    /// ```
    #[must_use]
    pub fn packets(&self) -> &[(Beat, Ump)] {
        &self.packets
    }

    /// Returns the beat of the last packet, or [`Beat::ZERO`] if there is none.
    ///
    /// The file the clip was made from can end later, with a rest after its last packet. That is
    /// its [`Sequence::end_of_track`](tutti_midi_file::smf::Sequence::end_of_track), which
    /// [`Sequence::beat_at`](tutti_midi_file::smf::Sequence::beat_at) places on a beat.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::ClipTimeline;
    /// use tutti_midi_effects::tutti_midi_file::clip::Timeline;
    /// use tutti_units::Beat;
    /// # use tutti_ump::Ump;
    /// # // A MIDI 1.0 Note On of middle C.
    /// # let on = Ump::masked([0x2090_3C64, 0, 0, 0]);
    ///
    /// let mut timeline = Timeline::default();
    /// timeline.packets = vec![(Beat::new(3.0), on)];
    /// assert_eq!(ClipTimeline::try_from(&timeline)?.end(), Beat::new(3.0));
    /// assert_eq!(ClipTimeline::default().end(), Beat::ZERO);
    /// # Ok::<(), tutti_midi_effects::ClipTimelineError>(())
    /// ```
    #[must_use]
    pub fn end(&self) -> Beat {
        self.packets.last().map_or(Beat::ZERO, |&(beat, _)| beat)
    }

    pub(crate) fn chased(&self) -> &[u32] {
        &self.chased
    }

    pub(crate) fn index(&self) -> &Index {
        &self.index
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
        let mut packets: Vec<(Beat, Ump)> = packets.into();
        packets.sort_by(|a, b| a.0.get().total_cmp(&b.0.get()));
        gather_messages(&mut packets);
        let protocol = |packet: &Ump| match packet.decode() {
            Ok(Message::Midi1ChannelVoice(..)) => Some(true),
            Ok(Message::Midi2ChannelVoice(..)) => Some(false),
            _ => None,
        };
        let midi1 = packets.iter().any(|e| protocol(&e.1) == Some(true))
            && !packets.iter().any(|e| protocol(&e.1) == Some(false));
        let chased: Arc<[u32]> = (0..)
            .zip(&packets)
            .filter(|(_, e)| !is_of_a_note(&e.1))
            .map(|(place, _)| place)
            .collect();
        let read: Vec<Ump> = chased
            .iter()
            .map(|&place| packets[place as usize].1)
            .collect();
        Ok(Self {
            packets: packets.into(),
            chased,
            midi1,
            index: Arc::new(Index::new(&read, default_modes())),
        })
    }
}

/// Which System Exclusive message `packet` is a part of, by its Group and, for one of 8-bit
/// bytes, its stream, and where it stands in the message.
fn part_of_a_message(packet: Ump) -> Option<((u8, Option<u8>), Form)> {
    match packet.decode() {
        Ok(Message::SysEx7(group, part)) => Some(((group.get(), None), part.form())),
        Ok(Message::SysEx8(group, part)) => {
            Some(((group.get(), Some(part.stream_id().get())), part.form()))
        }
        _ => None,
    }
}

/// Puts the packets of each System Exclusive message that ends next to its first one, on its
/// beat. `packets` are in the order of their beats, and stay so.
fn gather_messages(packets: &mut [(Beat, Ump)]) {
    // For each packet, the place of the one it goes with.
    let mut with: Vec<usize> = (0..packets.len()).collect();
    // The places of the messages begun and not yet ended.
    let mut open: BTreeMap<(u8, Option<u8>), Vec<usize>> = BTreeMap::new();
    for (place, &(_, packet)) in packets.iter().enumerate() {
        match part_of_a_message(packet) {
            Some((message, Form::Start)) => {
                open.insert(message, Vec::from([place]));
            }
            Some((message, Form::Continue)) => {
                if let Some(parts) = open.get_mut(&message) {
                    parts.push(place);
                }
            }
            Some((message, Form::End)) => {
                if let Some(parts) = open.remove(&message)
                    && let Some(&first) = parts.first()
                {
                    for part in parts.into_iter().chain([place]) {
                        with[part] = first;
                    }
                }
            }
            _ => {}
        }
    }
    let mut ordered: Vec<(usize, (Beat, Ump))> = with
        .into_iter()
        .zip(packets.iter())
        .map(|(first, &(_, packet))| (first, (packets[first].0, packet)))
        .collect();
    // Stable, so the parts of a message keep their order.
    ordered.sort_by_key(|&(first, _)| first);
    for (packet, (_, gathered)) in packets.iter_mut().zip(ordered) {
        *packet = gathered;
    }
}

/// Whether `packet` is a message that tells a receiver nothing of its status: a Note On, a Note
/// Off or a MIDI 1.0 Polyphonic Key Pressure.
fn is_of_a_note(packet: &Ump) -> bool {
    match packet.decode() {
        Ok(Message::Midi1ChannelVoice(_, voice)) => matches!(
            voice,
            channel_voice::Message::NoteOn { .. }
                | channel_voice::Message::NoteOff { .. }
                | channel_voice::Message::PolyphonicKeyPressure { .. }
        ),
        Ok(Message::Midi2ChannelVoice(_, voice)) => matches!(
            voice,
            ChannelVoice::NoteOn { .. } | ChannelVoice::NoteOff { .. }
        ),
        _ => false,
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

/// Why a timeline cannot be made into a [`ClipTimeline`].
///
/// # Examples
///
/// ```
/// use tutti_midi_effects::{ClipTimeline, ClipTimelineError};
/// use tutti_midi_effects::tutti_midi_file::clip::Timeline;
/// use tutti_units::Beat;
/// # use tutti_ump::Ump;
/// # // A MIDI 1.0 Note On and Note Off of channel 1.
/// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
/// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
///
/// let mut timeline = Timeline::default();
/// timeline.packets = vec![(Beat::new(f64::NAN), on(60))];
/// let refused = ClipTimeline::try_from(&timeline);
/// assert!(matches!(refused, Err(ClipTimelineError::NotFinite(_))));
/// ```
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
