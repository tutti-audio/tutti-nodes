//! The note ledger: which output note each sounding input note became.

use alloc::vec::Vec;

use crate::pedals::Pedals;
use tutti_midi1::channel_voice::{self, NoteNumber};
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::{U7, system};
use tutti_ump::midi2::{
    Attribute, ChannelVoice, ControlValue, Pitch, RegisteredPerNoteController, Velocity,
};
use tutti_ump::reserved::MaybeReserved;
use tutti_ump::{Address, Message, Ump};

/// The map of an effect that moves no note.
pub(crate) struct Unmoved;

impl NoteMap for Unmoved {}

/// Where an effect sends a channel and a note: its settings, as [`NoteLedger`] reads them.
///
/// The ledger asks when a note starts and keeps the answer. So a map that changes between two calls
/// does not move the end of a note that already sounds. Every method has a default that changes
/// nothing.
///
/// See [`NoteEffect`](crate::NoteEffect) for an example.
pub trait NoteMap {
    /// Returns the Group and channel that a channel voice message of `from` goes to, or `None` to
    /// drop it.
    ///
    /// See [`NoteEffect`](crate::NoteEffect) for an example.
    fn address(&self, from: Address) -> Option<Address> {
        Some(from)
    }

    /// Returns the note number that `note` of `from` becomes, or `None` to drop the note and its
    /// per-note messages.
    ///
    /// A pitch the note is told (the Pitch 7.9 attribute, Registered Per-Note Controller #3) moves
    /// as far as the number does.
    ///
    /// See [`NoteEffect`](crate::NoteEffect) for an example.
    fn note(&self, from: Address, note: NoteNumber) -> Option<NoteNumber> {
        let _ = from;
        Some(note)
    }

    /// Returns whether a message that has a Group goes on at all: `false` drops it.
    ///
    /// It is not asked about a Note Off, which follows its Note On. Utility and UMP Stream messages
    /// have no Group and always pass.
    ///
    /// # Examples
    ///
    /// A map that drops all but the first Group:
    ///
    /// ```
    /// use tutti_midi_effects::NoteMap;
    /// use tutti_ump::{Group, Message, Ump};
    /// use tutti_midi1::system::{Message as System, RealTime};
    ///
    /// struct FirstGroup;
    ///
    /// impl NoteMap for FirstGroup {
    ///     fn keeps(&self, message: &Message) -> bool {
    ///         matches!(message, Message::System(Group::MIN, _))
    ///     }
    /// }
    ///
    /// let tick = Message::System(Group::MIN, System::RealTime(RealTime::TimingClock));
    /// assert!(FirstGroup.keeps(&tick));
    /// ```
    fn keeps(&self, message: &Message) -> bool {
        let _ = message;
        true
    }
}

/// What a ledger refused, dropped or sent late since it was made. Every count saturates.
///
/// # Examples
///
/// ```
/// use tutti_midi_effects::{Transpose, Transposition};
/// # use tutti_ump::Ump;
/// # // A MIDI 1.0 Note On and Note Off of channel 1.
/// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
/// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
///
/// let mut transpose = Transpose::new(64, Transposition(127));
/// transpose.receive(on(60), |_| true); // no note 187
/// assert_eq!(transpose.counts().dropped_notes, 1);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Note Ons not sent: the ledger was full, the output refused the packet, or the output
    /// note still had a Note Off to deliver that the output refused again.
    pub refused_notes: u64,
    /// Note Ons the map gave no output for (out of range, or filtered out), or whose Pitch 7.9
    /// attribute left the pitch range.
    pub dropped_notes: u64,
    /// Per-note messages (and Portamento Controls) dropped with their note.
    pub dropped_messages: u64,
    /// Other messages the output refused. They are lost.
    pub refused_messages: u64,
    /// Note Offs the output refused. Each is kept and sent again, and is counted once.
    pub late_note_offs: u64,
    /// Note Offs that matched no Note On of the ledger, and were not sent.
    pub unmatched_note_offs: u64,
    /// Note Ons sent on an output note that another input note was already sounding.
    pub collisions: u64,
}

impl Counts {
    /// The counts of two ledgers together.
    pub(crate) fn plus(self, other: Self) -> Self {
        let add = u64::saturating_add;
        Self {
            refused_notes: add(self.refused_notes, other.refused_notes),
            dropped_notes: add(self.dropped_notes, other.dropped_notes),
            dropped_messages: add(self.dropped_messages, other.dropped_messages),
            refused_messages: add(self.refused_messages, other.refused_messages),
            late_note_offs: add(self.late_note_offs, other.late_note_offs),
            unmatched_note_offs: add(self.unmatched_note_offs, other.unmatched_note_offs),
            collisions: add(self.collisions, other.collisions),
        }
    }
}

fn count(counter: &mut u64) {
    *counter = counter.saturating_add(1);
}

/// A note of a Group and channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    address: Address,
    note: NoteNumber,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// The input note is down.
    Down,
    /// The input note ended, and another input note still sounds the same output note.
    Up,
    /// The Note Off is to be sent.
    Due,
    /// The Note Off was refused once, is counted, and is to be sent again.
    Late,
}

#[derive(Clone, Copy, Debug)]
struct Sent {
    key: Key,
    /// The Note Off that ends it: one of the Note On's protocol until the input's own arrives.
    off: Ump,
}

/// One Note On of the input.
#[derive(Clone, Copy, Debug)]
struct Entry {
    input: Key,
    /// What was sent for it, or `None` for a note that was dropped or refused: its Note Off and
    /// per-note messages are dropped too.
    sent: Option<Sent>,
    state: State,
}

impl Entry {
    fn is_due(&self) -> bool {
        matches!(self.state, State::Due | State::Late)
    }

    fn sends(&self, key: Key) -> bool {
        self.sent.is_some_and(|sent| sent.key == key)
    }
}

/// The notes of an input, and the output note each one is sounding.
///
/// It is what every effect that moves notes is built on. [`receive`](Self::receive) takes one
/// packet, rewrites it as a [`NoteMap`] says, and gives the result to `emit`. `emit` returns
/// whether it took the packet: a node's event output, or a `Vec` in a test.
///
/// Both protocols are rewritten in place: a MIDI 1.0 packet stays a MIDI 1.0 packet. Most programs
/// use [`NoteEffect`](crate::NoteEffect), which keeps a ledger and its map together.
///
/// # Note Offs
///
/// A Note Off ends what its Note On started, whatever the map says by then. Two Note Ons of one
/// input note are ended oldest first.
///
/// Two input notes may land on one output note. Each Note On is sent, and the collision is counted.
/// The Note Offs are sent when the last of the input notes ends, one for each Note On, as MIDI 1.0
/// asks of a sender (Detailed Specification 4.2.1, page A-3, "Assignment of Note On/Off Commands").
///
/// A refused Note Off is kept. A later [`flush`](Self::flush) sends it, and it goes before any new
/// Note On of its output note.
///
/// All Notes Off (controllers 123 to 127), All Sound Off (120) and System Reset end what the ledger
/// sounds for their channel or Group, with a Note Off for each.
///
/// # Per-note messages
///
/// Messages about one note follow that note:
///
/// - Polyphonic Pressure and Per-Note Pitch Bend.
/// - The Registered and Assignable Per-Note Controllers and Per-Note Management (M2-104 section
///   7.4).
/// - Portamento Control (CC 84), which names a key.
///
/// A note number with no note of the ledger goes where the map sends it now, as these may be sent
/// ahead of their Note On.
///
/// # Capacity and cost
///
/// The capacity is the number of Note Ons the ledger can keep at once. That counts notes that are
/// down, dropped ones included, and notes whose Note Off is not yet sent. A Note On past it is
/// refused and counted, and its Note Off then matches nothing.
///
/// After [`new`](Self::new) nothing allocates. Every loop is bounded by the capacity (at most a
/// search of the capacity for each kept note).
///
/// # Examples
///
/// ```
/// use tutti_midi_effects::{NoteLedger, Transposition};
/// # use tutti_ump::Ump;
/// # // A MIDI 1.0 Note On and Note Off of channel 1.
/// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
/// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
///
/// let mut ledger = NoteLedger::new(8);
/// let mut out = Vec::new();
/// let mut emit = |packet| {
///     out.push(packet);
///     true
/// };
/// ledger.receive(on(60), &Transposition(2), &mut emit);
/// ledger.receive(off(60), &Transposition(5), &mut emit);
/// assert_eq!(out, [on(62), off(62)]); // the second map does not move the end
/// ```
#[derive(Debug)]
pub struct NoteLedger {
    /// Oldest first. Never longer than `capacity`.
    entries: Vec<Entry>,
    capacity: usize,
    counts: Counts,
    /// What the output took and left down.
    pedals: Pedals,
}

impl NoteLedger {
    /// Returns an empty ledger that keeps `capacity` notes. It allocates here and nowhere else.
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::NoteLedger;
    ///
    /// let ledger = NoteLedger::new(8);
    /// assert_eq!(ledger.pending_offs(), 0);
    /// assert!(ledger.max_releases() >= 8);
    /// ```
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
            capacity,
            counts: Counts::default(),
            pedals: Pedals::new(),
        }
    }

    /// What was refused, dropped or sent late so far.
    #[must_use]
    pub fn counts(&self) -> Counts {
        self.counts
    }

    /// Gives `emit` what ends every note that the output has sounding from this ledger.
    ///
    /// Use it when a receiver goes away, or a node does. The ledger itself does not change, and
    /// what `emit` does not take is not counted. There are at most
    /// [`max_releases`](Self::max_releases) messages.
    ///
    /// # What is sent
    ///
    /// First, a Note Off for each note the output was given a Note On of and no Note Off, those
    /// still to be sent included.
    ///
    /// Then, for each pedal that the output took and was left down, a Control Change of value 0 on
    /// its channel, in its protocol: the damper (CC 64), Sostenuto (CC 66) and Hold 2 (CC 69).
    /// These keep a note sounding past its Note Off. A pedal that never went through the ledger is
    /// not touched.
    ///
    /// The Note Offs come first, as a player lets the keys go before the foot. The pedals then end
    /// at once what they kept, the notes of earlier Note Offs too.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::{NoteLedger, Transposition};
    /// # use tutti_ump::Ump;
    /// # // A MIDI 1.0 Note On and Note Off of channel 1.
    /// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
    /// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
    ///
    /// let mut ledger = NoteLedger::new(8);
    /// ledger.receive(on(60), &Transposition(0), |_| true);
    /// let mut ends = Vec::new();
    /// ledger.releases(|packet| {
    ///     ends.push(packet);
    ///     true
    /// });
    /// assert_eq!(ends, [off(60)]);
    /// ```
    pub fn releases(&self, mut emit: impl FnMut(Ump) -> bool) {
        for sent in self.entries.iter().filter_map(|e| e.sent) {
            emit(sent.off);
        }
        self.pedals.lift(&mut emit);
    }

    /// Returns the room an output needs beside one message for each packet read: the notes the
    /// ledger keeps, since one All Notes Off ends them all, a Note Off for each.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::NoteLedger;
    ///
    /// assert_eq!(NoteLedger::new(64).max_output(), 64);
    /// ```
    #[must_use]
    pub fn max_output(&self) -> usize {
        self.capacity
    }

    /// Returns the most messages [`releases`](Self::releases) gives.
    #[must_use]
    pub fn max_releases(&self) -> usize {
        self.capacity + Pedals::MOST_LIFTS
    }

    /// Reads a packet that went to the output without going through the ledger, for the pedals
    /// it moves.
    pub(crate) fn passed(&mut self, packet: Ump) {
        self.pedals.sent(packet);
    }

    /// Returns how many Note Offs a [`flush`](Self::flush) would send.
    ///
    /// A node with some is not idle.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::{NoteLedger, Transposition};
    /// # use tutti_ump::Ump;
    /// # // A MIDI 1.0 Note On and Note Off of channel 1.
    /// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
    /// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
    ///
    /// let mut ledger = NoteLedger::new(8);
    /// ledger.receive(on(60), &Transposition(0), |_| true);
    /// ledger.receive(off(60), &Transposition(0), |_| false);
    /// assert_eq!(ledger.pending_offs(), 1);
    /// ```
    #[must_use]
    pub fn pending_offs(&self) -> usize {
        self.entries.iter().filter(|e| e.is_due()).count()
    }

    /// Sends the Note Offs that `emit` refused, oldest first. A node calls it at the start of each
    /// block.
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::{NoteLedger, Transposition};
    /// # use tutti_ump::Ump;
    /// # // A MIDI 1.0 Note On and Note Off of channel 1.
    /// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
    /// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
    ///
    /// let mut ledger = NoteLedger::new(8);
    /// ledger.receive(on(60), &Transposition(0), |_| true);
    /// ledger.receive(off(60), &Transposition(0), |_| false); // the output is full
    /// let mut out = Vec::new();
    /// ledger.flush(|packet| {
    ///     out.push(packet);
    ///     true
    /// });
    /// assert_eq!(out, [off(60)]);
    /// ```
    pub fn flush(&mut self, mut emit: impl FnMut(Ump) -> bool) {
        self.send_offs(&mut emit);
    }

    /// Ends every note the ledger sounds, with a Note Off for each: call it before you bypass a
    /// node.
    ///
    /// A Note Off that the output refuses is kept, as ever. No pedal is lifted.
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::{NoteLedger, Transposition};
    /// # use tutti_ump::Ump;
    /// # // A MIDI 1.0 Note On and Note Off of channel 1.
    /// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
    /// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
    ///
    /// let mut ledger = NoteLedger::new(8);
    /// ledger.receive(on(60), &Transposition(0), |_| true);
    /// let mut out = Vec::new();
    /// ledger.release_all(|packet| {
    ///     out.push(packet);
    ///     true
    /// });
    /// assert_eq!(out, [off(60)]);
    /// ledger.release_all(|_| panic!("nothing is left to end"));
    /// ```
    pub fn release_all(&mut self, mut emit: impl FnMut(Ump) -> bool) {
        self.release(|_| true);
        self.send_offs(&mut emit);
    }

    /// Reads one packet and gives what it becomes under `map` to `emit`.
    ///
    /// See [`NoteLedger`] for an example.
    pub fn receive<M: NoteMap + ?Sized>(
        &mut self,
        packet: Ump,
        map: &M,
        mut emit: impl FnMut(Ump) -> bool,
    ) {
        // A packet that is no message is forwarded as it is.
        let Ok(message) = packet.decode() else {
            return self.send(packet, &mut emit);
        };
        match message {
            Message::Midi1ChannelVoice(address, _) | Message::Midi2ChannelVoice(address, _) => {
                self.channel_voice(address, &message, map, &mut emit);
            }
            Message::Utility(_) | Message::Stream(_) => self.send(packet, &mut emit),
            _ => {
                if !map.keeps(&message) {
                    return;
                }
                self.send(packet, &mut emit);
                if let Message::System(group, system::Message::RealTime(system::RealTime::Reset)) =
                    message
                {
                    self.release(|input| input.address.group == group);
                    self.send_offs(&mut emit);
                }
            }
        }
    }

    fn channel_voice<M: NoteMap + ?Sized>(
        &mut self,
        address: Address,
        message: &Message,
        map: &M,
        emit: &mut dyn FnMut(Ump) -> bool,
    ) {
        if let Some((_, note)) = message.ended_note() {
            return self.note_off(Key { address, note }, message, emit);
        }
        if !map.keeps(message) {
            return;
        }
        if let Some((_, note)) = message.started_note() {
            return self.note_on(Key { address, note }, message, map, emit);
        }
        if let Some(note) = per_note(message) {
            return self.follow(Key { address, note }, message, map, emit);
        }
        let Some(to) = map.address(address) else {
            return;
        };
        if let Some(source) = portamento_source(message) {
            return self.portamento(
                Key {
                    address,
                    note: source,
                },
                to,
                message,
                map,
                emit,
            );
        }
        if let Some(packet) = rewrite(message, to, None) {
            self.send(packet, emit);
        }
        if ends_all_notes(message) {
            self.release(|input| input.address == address);
            self.send_offs(emit);
        }
    }

    fn note_on<M: NoteMap + ?Sized>(
        &mut self,
        input: Key,
        message: &Message,
        map: &M,
        emit: &mut dyn FnMut(Ump) -> bool,
    ) {
        self.send_offs(emit);
        if self.entries.len() >= self.capacity {
            count(&mut self.counts.refused_notes);
            return;
        }
        let sent = match mapped(map, input) {
            None => None,
            Some(key) => rewrite(message, key.address, Some((input.note, key.note))).map(|on| {
                let off = note_off_for(message, key.address, key.note);
                (on, Sent { key, off })
            }),
        };
        let sent = match sent {
            None => {
                count(&mut self.counts.dropped_notes);
                None
            }
            // A Note Off still to be sent for this note would end the new one.
            Some((_, sent)) if self.entries.iter().any(|e| e.is_due() && e.sends(sent.key)) => {
                count(&mut self.counts.refused_notes);
                None
            }
            Some((on, sent)) => {
                let collides = self.entries.iter().any(|e| e.sends(sent.key));
                if emit(on) {
                    if collides {
                        count(&mut self.counts.collisions);
                    }
                    Some(sent)
                } else {
                    count(&mut self.counts.refused_notes);
                    None
                }
            }
        };
        self.entries.push(Entry {
            input,
            sent,
            state: State::Down,
        });
    }

    fn note_off(&mut self, input: Key, message: &Message, emit: &mut dyn FnMut(Ump) -> bool) {
        let Some(index) = self
            .entries
            .iter()
            .position(|e| e.state == State::Down && e.input == input)
        else {
            count(&mut self.counts.unmatched_note_offs);
            return;
        };
        let entry = &mut self.entries[index];
        match &mut entry.sent {
            None => {
                self.entries.remove(index);
            }
            Some(sent) => {
                if let Some(off) =
                    rewrite(message, sent.key.address, Some((input.note, sent.key.note)))
                {
                    sent.off = off;
                }
                entry.state = State::Up;
                self.end_unsounded();
            }
        }
        self.send_offs(emit);
    }

    /// Sends a per-note message to the note or notes that `input` sounds.
    fn follow<M: NoteMap + ?Sized>(
        &mut self,
        input: Key,
        message: &Message,
        map: &M,
        emit: &mut dyn FnMut(Ump) -> bool,
    ) {
        let mut down = false;
        let mut sounding = false;
        for index in 0..self.entries.len() {
            let entry = self.entries[index];
            if entry.state != State::Down || entry.input != input {
                continue;
            }
            down = true;
            let Some(sent) = entry.sent else {
                continue;
            };
            sounding = true;
            // Once for each output note.
            let done = self.entries[..index]
                .iter()
                .any(|e| e.state == State::Down && e.input == input && e.sends(sent.key));
            if !done {
                self.send_per_note(input, sent.key, message, emit);
            }
        }
        if down {
            if !sounding {
                count(&mut self.counts.dropped_messages);
            }
            return;
        }
        // No note of the number is down: the release of the newest one, if the ledger still
        // keeps it, or else a note to come.
        let released = self
            .entries
            .iter()
            .rev()
            .find(|e| e.input == input)
            .and_then(|e| e.sent)
            .map(|sent| sent.key);
        match released.or_else(|| mapped(map, input)) {
            Some(key) => self.send_per_note(input, key, message, emit),
            None => count(&mut self.counts.dropped_messages),
        }
    }

    fn send_per_note(
        &mut self,
        input: Key,
        output: Key,
        message: &Message,
        emit: &mut dyn FnMut(Ump) -> bool,
    ) {
        match rewrite(message, output.address, Some((input.note, output.note))) {
            Some(packet) => self.send(packet, emit),
            None => count(&mut self.counts.dropped_messages),
        }
    }

    /// Portamento Control names the key the next note glides from: the note the ledger sounds
    /// for that key, else where the map sends it.
    fn portamento<M: NoteMap + ?Sized>(
        &mut self,
        source: Key,
        to: Address,
        message: &Message,
        map: &M,
        emit: &mut dyn FnMut(Ump) -> bool,
    ) {
        let sounded = self
            .entries
            .iter()
            .rev()
            .filter(|e| e.input == source)
            .find_map(|e| e.sent)
            .map(|sent| sent.key.note);
        let packet = sounded
            .or_else(|| map.note(source.address, source.note))
            .and_then(|note| rewrite(message, to, Some((source.note, note))));
        match packet {
            Some(packet) => self.send(packet, emit),
            None => count(&mut self.counts.dropped_messages),
        }
    }

    /// Ends the input notes `ends` names, as if each had its Note Off.
    fn release(&mut self, ends: impl Fn(Key) -> bool) {
        self.entries
            .retain(|e| !(e.sent.is_none() && ends(e.input)));
        for entry in &mut self.entries {
            if entry.state == State::Down && ends(entry.input) {
                entry.state = State::Up;
            }
        }
        self.end_unsounded();
    }

    /// Marks to be sent the Note Offs of every output note no input note holds down.
    fn end_unsounded(&mut self) {
        for index in 0..self.entries.len() {
            let entry = self.entries[index];
            let (State::Up, Some(sent)) = (entry.state, entry.sent) else {
                continue;
            };
            let down = self
                .entries
                .iter()
                .any(|e| e.state == State::Down && e.sends(sent.key));
            if !down {
                self.entries[index].state = State::Due;
            }
        }
    }

    fn send_offs(&mut self, emit: &mut dyn FnMut(Ump) -> bool) {
        let late = &mut self.counts.late_note_offs;
        self.entries.retain_mut(|entry| {
            let (true, Some(sent)) = (entry.is_due(), entry.sent) else {
                return true;
            };
            if emit(sent.off) {
                return false;
            }
            if entry.state == State::Due {
                count(late);
                entry.state = State::Late;
            }
            true
        });
    }

    fn send(&mut self, packet: Ump, emit: &mut dyn FnMut(Ump) -> bool) {
        if emit(packet) {
            self.pedals.sent(packet);
        } else {
            count(&mut self.counts.refused_messages);
        }
    }
}

/// Where `map` sends the note `from`.
fn mapped<M: NoteMap + ?Sized>(map: &M, from: Key) -> Option<Key> {
    Some(Key {
        address: map.address(from.address)?,
        note: map.note(from.address, from.note)?,
    })
}

/// The note of a per-note message that is neither a Note On nor a Note Off.
fn per_note(message: &Message) -> Option<NoteNumber> {
    match *message {
        Message::Midi1ChannelVoice(
            _,
            channel_voice::Message::PolyphonicKeyPressure { note, .. },
        ) => Some(note),
        Message::Midi2ChannelVoice(_, voice) => voice.note(),
        _ => None,
    }
}

/// The source key of a Portamento Control, which MIDI 2.0 keeps in the top 7 bits of the data
/// (M2-104 section 7.4.6.1).
fn portamento_source(message: &Message) -> Option<NoteNumber> {
    match *message {
        Message::Midi1ChannelVoice(
            _,
            channel_voice::Message::ControlChange { controller, value },
        ) if controller == ControllerNumber::PORTAMENTO_CONTROL => Some(value.into()),
        Message::Midi2ChannelVoice(_, ChannelVoice::ControlChange { controller, value })
            if controller == ControllerNumber::PORTAMENTO_CONTROL =>
        {
            Some(value.to_u7().into())
        }
        _ => None,
    }
}

/// All Sound Off (120), and All Notes Off with the four mode messages that also are one (123 to
/// 127; MIDI 1.0 Detailed Specification, "Mode Messages as All Notes Off Messages").
pub(crate) fn ends_all_notes(message: &Message) -> bool {
    let controller = match *message {
        Message::Midi1ChannelVoice(_, channel_voice::Message::ControlChange { controller, .. })
        | Message::Midi2ChannelVoice(_, ChannelVoice::ControlChange { controller, .. }) => {
            controller
        }
        _ => return false,
    };
    controller.ends_notes()
}

/// The Note Off of `on`'s protocol for `note` of `address`, for a note that is ended with none of
/// its input's: velocity 64, the figure MIDI 1.0 gives a sender that senses none, or its MIDI 2.0
/// centre. It carries no attribute.
pub(crate) fn note_off_for(on: &Message, address: Address, note: NoteNumber) -> Ump {
    Ump::from(match on {
        Message::Midi1ChannelVoice(..) => Message::midi1(
            address,
            channel_voice::Message::note_off(note, U7::new(64).unwrap_or(U7::MIN)),
        ),
        _ => Message::midi2(address, ChannelVoice::note_off(note, Velocity::CENTER)),
    })
}

/// `pitch` moved by as many semitones as `from` is from `to`, or `None` when that leaves the
/// range a pitch has.
fn moved(pitch: Pitch, from: NoteNumber, to: NoteNumber) -> Option<Pitch> {
    let semitones = i64::from(to.get()) - i64::from(from.get());
    // A semitone is 2^25 in Q7.25.
    u32::try_from(i64::from(pitch.q7_25()) + (semitones << 25))
        .ok()
        .map(Pitch::from_q7_25)
}

/// The packet of a channel voice message sent to `address` with its note moved as `notes` says
/// (from, to), along with any pitch it tells the note. `None` when that pitch leaves the range;
/// a Note Off's stops at the end of the range instead, as a Note Off is never dropped.
fn rewrite(
    message: &Message,
    address: Address,
    notes: Option<(NoteNumber, NoteNumber)>,
) -> Option<Ump> {
    let to = |note: NoteNumber| notes.map_or(note, |(_, to)| to);
    let pitch = |pitch: Pitch| match notes {
        None => Some(pitch),
        Some((from, to)) => moved(pitch, from, to),
    };
    Some(Ump::from(match *message {
        Message::Midi1ChannelVoice(_, voice) => {
            use channel_voice::Message as M;
            Message::midi1(
                address,
                match voice {
                    M::NoteOff { note, velocity } => M::NoteOff {
                        note: to(note),
                        velocity,
                    },
                    M::NoteOn { note, velocity } => M::NoteOn {
                        note: to(note),
                        velocity,
                    },
                    M::PolyphonicKeyPressure { note, pressure } => M::PolyphonicKeyPressure {
                        note: to(note),
                        pressure,
                    },
                    M::ControlChange { controller, value } => M::ControlChange {
                        controller,
                        value: match notes {
                            Some((_, into))
                                if controller == ControllerNumber::PORTAMENTO_CONTROL =>
                            {
                                into.into()
                            }
                            _ => value,
                        },
                    },
                    other @ (M::ProgramChange(_) | M::ChannelPressure(_) | M::PitchBend(_)) => {
                        other
                    }
                },
            )
        }
        Message::Midi2ChannelVoice(_, mut voice) => {
            match &mut voice {
                ChannelVoice::NoteOn {
                    note, attribute, ..
                } => {
                    *note = to(*note);
                    if let Attribute::Pitch7_9(told) = attribute {
                        *told = pitch(*told)?;
                    }
                }
                ChannelVoice::NoteOff {
                    note, attribute, ..
                } => {
                    if let (Attribute::Pitch7_9(told), Some((from, into))) = (attribute, notes) {
                        let semitones = f64::from(into.get()) - f64::from(from.get());
                        *told = told.offset_by(tutti_ump::tutti_units::Semitones::new(semitones));
                    }
                    *note = to(*note);
                }
                ChannelVoice::RegisteredPerNoteController {
                    note,
                    controller,
                    value,
                } => {
                    *note = to(*note);
                    if *controller == MaybeReserved::Value(RegisteredPerNoteController::Pitch7_25) {
                        let told = pitch(Pitch::from_q7_25(value.get()))?;
                        *value = ControlValue::new(told.q7_25());
                    }
                }
                ChannelVoice::AssignablePerNoteController { note, .. }
                | ChannelVoice::PerNotePitchBend { note, .. }
                | ChannelVoice::PolyPressure { note, .. }
                | ChannelVoice::PerNoteManagement { note, .. } => *note = to(*note),
                ChannelVoice::ControlChange { controller, value } => {
                    if let (true, Some((_, into))) =
                        (*controller == ControllerNumber::PORTAMENTO_CONTROL, notes)
                    {
                        // The low 25 bits are undefined: they stay as they were.
                        let low = value.get() & 0x01FF_FFFF;
                        *value = ControlValue::new((u32::from(into.get()) << 25) | low);
                    }
                }
                ChannelVoice::RegisteredController { .. }
                | ChannelVoice::AssignableController { .. }
                | ChannelVoice::RelativeRegisteredController { .. }
                | ChannelVoice::RelativeAssignableController { .. }
                | ChannelVoice::ProgramChange { .. }
                | ChannelVoice::ChannelPressure(_)
                | ChannelVoice::PitchBend(_) => {}
            }
            Message::midi2(address, voice)
        }
        _ => return None,
    }))
}
