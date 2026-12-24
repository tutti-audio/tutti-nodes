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

/// The notes sounding after a stream of packets that is passed on as it is: what a sender keeps to
/// end them when its receiver goes away, or it does.
///
/// Unlike a [`NoteLedger`](crate::NoteLedger) it changes nothing: each packet given to
/// [`send`](Self::send) is offered to the output as it is, a Note Off that matches no Note On too.
/// What the output takes is kept: a Note On starts a note, and a Note Off ends the oldest note of
/// its number, Group and channel. A System Reset the output takes ends every note of its Group.
///
/// **After All Notes Off or All Sound Off** (controllers 120 and 123 to 127) a note is still kept,
/// since neither replaces its Note Off (MIDI 1.0 Detailed Specification 4.2.1, "Mode Messages as
/// All Notes Off Messages"), but its place goes to a new note when there is no other.
///
/// A Note On past the capacity is refused: it is not offered to the output, as nothing could end
/// it. After [`new`](Self::new) nothing allocates, and every loop is bounded by the capacity.
///
/// ```
/// use tutti_midi_effects::SentNotes;
/// use tutti_ump::Ump;
///
/// let mut sent = SentNotes::new(16);
/// // A MIDI 1.0 Note On of key 60 goes out.
/// assert!(sent.send(Ump::masked([0x2090_3C64, 0, 0, 0]), |_| true));
/// let mut offs = Vec::new();
/// sent.releases(|off| {
///     offs.push(off);
///     true
/// });
/// assert_eq!(offs, [Ump::masked([0x2080_3C40, 0, 0, 0])]);
/// ```
#[derive(Debug)]
pub struct SentNotes {
    /// Oldest first. Never longer than `capacity`.
    notes: Vec<Sounding>,
    capacity: usize,
    pedals: Pedals,
}

impl SentNotes {
    /// A record of at most `capacity` notes sounding at once.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            notes: Vec::with_capacity(capacity),
            capacity,
            pedals: Pedals::new(),
        }
    }

    /// The most notes it keeps.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Offers `packet` to `emit`, which answers whether it took it, and keeps what it starts or
    /// ends. Returns `false` for a packet that did not go out: one `emit` did not take, or a Note
    /// On past the capacity.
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

    /// Gives `emit` what ends every note sounding, and changes nothing: a Note Off for each in
    /// the protocol of its Note On, oldest first, and then what lifts each pedal the output took
    /// and was left down that keeps notes sounding, as
    /// [`NoteLedger::releases`](crate::NoteLedger::releases) says. There are at most
    /// [`max_releases`](Self::max_releases) messages. What `emit` does not take is not sent again.
    pub fn releases(&self, mut emit: impl FnMut(Ump) -> bool) {
        for on in &self.notes {
            emit(on.off);
        }
        self.pedals.lift(&mut emit);
    }

    /// The most messages [`releases`](Self::releases) gives.
    #[must_use]
    pub fn max_releases(&self) -> usize {
        self.capacity + Pedals::MOST_LIFTS
    }
}
