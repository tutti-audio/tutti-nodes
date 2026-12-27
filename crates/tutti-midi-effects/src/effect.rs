//! [`NoteEffect`]: a sender and the map it moves notes by.

use tutti_ump::Ump;

use tutti_ump::sender::{Counts, NoteMap, Relay};

/// An effect that moves or drops notes, such as [`Transpose`](crate::Transpose).
///
/// It is a [`Relay`] with a [`NoteMap`] as its settings. The map says where a note goes, and
/// the sender remembers where each sounding note went. So the settings may change at any time, and
/// a sounding note keeps what it started with.
///
/// You give it one packet at a time, with a closure that takes the output. The closure returns
/// whether it took the packet.
///
/// # Examples
///
/// A map of your own, which moves every note up an octave:
///
/// ```
/// use tutti_midi_effects::{NoteEffect, NoteMap};
/// use tutti_midi1::channel_voice::NoteNumber;
/// use tutti_ump::Address;
/// # use tutti_ump::Ump;
/// # // A MIDI 1.0 Note On and Note Off of channel 1.
/// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
/// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
///
/// struct OctaveUp;
///
/// impl NoteMap for OctaveUp {
///     fn note(&self, _: Address, note: NoteNumber) -> Option<NoteNumber> {
///         NoteNumber::new(note.get() + 12)
///     }
/// }
///
/// let mut effect = NoteEffect::new(64, OctaveUp);
/// let mut out = Vec::new();
/// effect.receive(on(60), |packet| {
///     out.push(packet);
///     true
/// });
/// assert_eq!(out, [on(72)]);
/// ```
#[derive(Debug)]
pub struct NoteEffect<M> {
    sender: Relay,
    settings: M,
}

impl<M: NoteMap> NoteEffect<M> {
    /// Returns an effect with `settings` that keeps `capacity` notes (see [`Relay`]).
    ///
    /// It allocates here and nowhere else.
    /// # Examples
    ///
    /// Room for one note: a second is refused.
    ///
    /// ```
    /// use tutti_midi_effects::{Transpose, Transposition};
    /// # use tutti_ump::Ump;
    /// # // A MIDI 1.0 Note On and Note Off of channel 1.
    /// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
    /// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
    ///
    /// let mut transpose = Transpose::new(1, Transposition(0));
    /// transpose.receive(on(60), |_| true);
    /// transpose.receive(on(64), |_| true);
    /// assert_eq!(transpose.counts().refused_notes, tutti_units::Losses::refused(1));
    /// ```
    #[must_use]
    pub fn new(capacity: usize, settings: M) -> Self {
        Self {
            sender: Relay::new(capacity),
            settings,
        }
    }

    /// Returns the settings of what comes from now on.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::{Transpose, Transposition};
    ///
    /// let transpose = Transpose::new(64, Transposition(3));
    /// assert_eq!(*transpose.settings(), Transposition(3));
    /// ```
    #[must_use]
    pub fn settings(&self) -> &M {
        &self.settings
    }

    /// Sets the settings of what comes from now on.
    ///
    /// A note that already sounds keeps the settings it started with.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::{Transpose, Transposition};
    ///
    /// let mut transpose = Transpose::new(64, Transposition(12));
    /// transpose.set_settings(Transposition(-12));
    /// assert_eq!(*transpose.settings(), Transposition(-12));
    /// ```
    pub fn set_settings(&mut self, settings: M) {
        self.settings = settings;
    }

    /// Reads one packet and gives what it becomes to `emit`, which returns whether it took it.
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::{MidiFilter, Pass};
    /// # use tutti_ump::Ump;
    /// # // A MIDI 1.0 Note On and Note Off of channel 1.
    /// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
    /// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
    ///
    /// let mut filter = MidiFilter::new(64, Pass::default());
    /// let mut out = Vec::new();
    /// filter.receive(on(60), |packet| {
    ///     out.push(packet);
    ///     true
    /// });
    /// assert_eq!(out, [on(60)]);
    /// ```
    pub fn receive(&mut self, packet: Ump, emit: impl FnMut(Ump) -> bool) {
        // What was not sent is counted.
        let _ = self.sender.send_mapped(packet, &self.settings, emit);
    }

    /// Sends the Note Offs that `emit` refused earlier ([`Relay::flush`]).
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
    /// let mut transpose = Transpose::new(64, Transposition(0));
    /// transpose.receive(on(60), |_| true);
    /// transpose.receive(off(60), |_| false); // the output is full
    /// assert_eq!(transpose.pending(), 1);
    /// transpose.flush(|_| true);
    /// assert_eq!(transpose.pending(), 0);
    /// ```
    pub fn flush(&mut self, emit: impl FnMut(Ump) -> bool) {
        self.sender.flush(emit);
    }

    /// Ends every note that sounds, with a Note Off for each ([`Relay::end_notes`]).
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
    /// let mut transpose = Transpose::new(64, Transposition(0));
    /// transpose.receive(on(60), |_| true);
    /// let mut ended = 0;
    /// transpose.release_all(|_| {
    ///     ended += 1;
    ///     true
    /// });
    /// assert_eq!(ended, 1);
    /// ```
    pub fn release_all(&mut self, emit: impl FnMut(Ump) -> bool) {
        self.sender.end_notes(emit);
    }

    /// Returns how many messages wait to be sent because the output refused them
    /// ([`Relay::pending`]).
    #[must_use]
    pub fn pending(&self) -> usize {
        self.sender.pending()
    }

    /// Returns what was refused, dropped or sent late so far.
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
    /// let mut transpose = Transpose::new(64, Transposition(0));
    /// transpose.receive(off(60), |_| true); // a Note Off with no Note On
    /// assert_eq!(transpose.counts().unmatched_note_offs, 1);
    /// ```
    #[must_use]
    pub fn counts(&self) -> Counts {
        self.sender.counts()
    }
}
