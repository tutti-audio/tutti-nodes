//! [`SentNotes`]: the notes a stream passed on has sounding.

use alloc::vec::Vec;

use tutti_ump::midi2::ChannelVoice;
use tutti_ump::{Address, Message, Ump};

use tutti_midi1::channel_voice::{self, NoteNumber};
use tutti_midi1::system;

use crate::ledger::{ends_all_notes, note_off_for};

use crate::pedals::Pedals;

/// One Note On that was sent and has had no Note Off.
#[derive(Clone, Copy, Debug)]
struct Sounding {
    address: Address,
    note: NoteNumber,
    /// The Note Off that ends it, of the Note On's protocol.
    off: Ump,
    /// Whether an All Notes Off or All Sound Off came after it.
    silenced: bool,
}

/// Remembers which notes sound after a stream of packets that you pass on as it is.
///
/// Use it to end them when the receiver goes away, or you do. Unlike a
/// [`NoteLedger`](crate::NoteLedger) it changes nothing: [`send`](Self::send) offers each packet to
/// the output as it is, a Note Off that matches no Note On too.
///
/// It keeps what the output takes. A Note On starts a note, and a Note Off ends the oldest note of
/// its number, Group and channel. A System Reset that the output takes ends every note of its
/// Group.
///
/// After All Notes Off or All Sound Off (controllers 120 and 123 to 127) a note is still kept,
/// since neither replaces its Note Off (MIDI 1.0 Detailed Specification 4.2.1, "Mode Messages as
/// All Notes Off Messages"). Its place goes to a new note when there is no other.
///
/// A Note On past the capacity is refused and not offered to the output, as nothing could end it.
/// After [`new`](Self::new) nothing allocates, and every loop is bounded by the capacity.
///
/// # Examples
///
/// ```
/// use tutti_midi_effects::SentNotes;
/// # use tutti_ump::Ump;
/// # // A MIDI 1.0 Note On and Note Off of channel 1.
/// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
/// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
///
/// let mut sent = SentNotes::new(16);
/// assert!(sent.send(on(60), |_| true));
/// let mut ends = Vec::new();
/// sent.releases(|packet| {
///     ends.push(packet);
///     true
/// });
/// assert_eq!(ends, [off(60)]);
/// ```
#[derive(Debug)]
pub struct SentNotes {
    /// Oldest first. Never longer than `capacity`.
    notes: Vec<Sounding>,
    capacity: usize,
    pedals: Pedals,
}

impl SentNotes {
    /// Returns a record of at most `capacity` notes sounding at once. It allocates here and nowhere
    /// else.
    ///
    /// See [`SentNotes`] for an example.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            notes: Vec::with_capacity(capacity),
            capacity,
            pedals: Pedals::new(),
        }
    }

    /// Returns the most notes it keeps.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Offers `packet` to `emit`, which returns whether it took it, and keeps what it starts or
    /// ends.
    ///
    /// Returns `false` for a packet that did not go out: one `emit` did not take, or a Note On past
    /// the capacity.
    /// # Examples
    ///
    /// A record of one note refuses a second:
    ///
    /// ```
    /// use tutti_midi_effects::SentNotes;
    /// # use tutti_ump::Ump;
    /// # // A MIDI 1.0 Note On and Note Off of channel 1.
    /// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
    /// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
    ///
    /// let mut sent = SentNotes::new(1);
    /// assert!(sent.send(on(60), |_| true));
    /// assert!(!sent.send(on(64), |_| panic!("not offered")));
    /// assert_eq!(sent.capacity(), 1);
    /// ```
    #[must_use]
    pub fn send(&mut self, packet: Ump, emit: impl FnOnce(Ump) -> bool) -> bool {
        let Ok(message) = packet.decode() else {
            return emit(packet);
        };
        if let Some((address, note)) = message.ended_note() {
            let taken = emit(packet);
            if taken
                && let Some(index) = self
                    .notes
                    .iter()
                    .position(|on| on.address == address && on.note == note)
            {
                self.notes.remove(index);
            }
            return taken;
        }
        if let Some((address, note)) = message.started_note() {
            let full = self.notes.len() >= self.capacity;
            let silenced = self.notes.iter().position(|on| on.silenced);
            if full && silenced.is_none() {
                return false;
            }
            let taken = emit(packet);
            if taken {
                if full && let Some(index) = silenced {
                    self.notes.remove(index);
                }
                self.notes.push(Sounding {
                    address,
                    note,
                    off: note_off_for(&message, address, note),
                    silenced: false,
                });
            }
            return taken;
        }
        let taken = emit(packet);
        if taken {
            self.pedals.sent(packet);
            self.follow(&message);
        }
        taken
    }

    /// What a message that names no note says of the notes sounding.
    fn follow(&mut self, message: &Message) {
        match *message {
            Message::System(group, system::Message::RealTime(system::RealTime::Reset)) => {
                self.notes.retain(|on| on.address.group != group);
            }
            Message::Midi1ChannelVoice(address, channel_voice::Message::ControlChange { .. })
            | Message::Midi2ChannelVoice(address, ChannelVoice::ControlChange { .. })
                if ends_all_notes(message) =>
            {
                for on in &mut self.notes {
                    on.silenced |= on.address == address;
                }
            }
            _ => {}
        }
    }

    /// Gives `emit` what ends every note sounding, and changes nothing.
    ///
    /// That is a Note Off for each, in the protocol of its Note On, oldest first. Then comes what
    /// lifts each pedal that the output took and was left down, as
    /// [`NoteLedger::releases`](crate::NoteLedger::releases) says. What `emit` does not take is not
    /// sent again.
    ///
    /// See [`SentNotes`] for an example.
    pub fn releases(&self, mut emit: impl FnMut(Ump) -> bool) {
        for on in &self.notes {
            emit(on.off);
        }
        self.pedals.lift(&mut emit);
    }

    /// Returns the most messages [`releases`](Self::releases) gives.
    #[must_use]
    pub fn max_releases(&self) -> usize {
        self.capacity + Pedals::MOST_LIFTS
    }
}
