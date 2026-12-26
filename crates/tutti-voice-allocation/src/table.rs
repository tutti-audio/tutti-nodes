//! The voices an instrument sounds, in the places the allocator decides.

use alloc::vec::Vec;

use tutti_midi1::channel_voice::{self, NoteNumber};
use tutti_midi1::{MidiChannel, U7};
use tutti_ump::midi2::{ChannelVoice, Velocity};
use tutti_units::{Amplitude, Semitones};
use tutti_universal_sysex::Addressed;
use tutti_universal_sysex::tuning::{KeyTable, NoSuchTuning};

use crate::{
    Glide, Instant, Layout, NoteControl, Patch, VoiceAllocator, VoiceCommand, VoiceConfig, VoiceId,
    VoiceSpec, Zones,
};

/// What a voice is told when a note starts it.
///
/// It is [`VoiceCommand::Start`] without the ids. See [`VoiceTable`] for an example.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoteStart {
    /// The note's channel.
    pub channel: MidiChannel,
    /// The note number: which key.
    pub key: NoteNumber,
    /// How far the key sounds from its equal-tempered pitch.
    pub tune: Semitones,
    /// How hard the key was struck, at least 1.
    pub velocity: Velocity,
    /// What the patch said.
    pub spec: VoiceSpec,
    /// The slide it starts with, if any.
    pub glide: Option<Glide>,
}

/// One voice of your instrument, as a [`VoiceTable`] drives it.
///
/// A voice is built once, idle, and used again and again. No method may allocate if you call the
/// table from the audio thread.
///
/// See [`VoiceTable`] for an example.
pub trait NoteVoice {
    /// What [`start`](Self::start) needs besides the note, such as the sounds of a sampler.
    ///
    /// Use `()` if it needs nothing.
    type Context: ?Sized;

    /// Starts playing `note` from the beginning of its envelope.
    fn start(&mut self, note: &NoteStart, context: &Self::Context);

    /// Moves to a new key without restarting the sound.
    ///
    /// A voice that was releasing comes back.
    fn retarget(
        &mut self,
        key: NoteNumber,
        tune: Semitones,
        velocity: Velocity,
        glide: Option<Glide>,
    );

    /// Changes how far the key is from equal temperament, without restarting.
    fn tune(&mut self, tune: Semitones);

    /// Lets the note go into its release.
    fn release(&mut self, velocity: Velocity);

    /// Lets the note go into a short release that you choose.
    fn damp(&mut self);

    /// Returns a releasing voice to its sustain, as the sustain pedal asks.
    ///
    /// See [`VoiceCommand::Recapture`]. A voice with no sustain level ignores it.
    fn recapture(&mut self) {}

    /// Takes a value of a per-note controller. A voice without them ignores it.
    fn control(&mut self, _control: NoteControl) {}

    /// Returns the per-note controllers to their defaults.
    fn reset_controls(&mut self) {}

    /// Returns how loud the voice is now, for stealing the quietest one.
    fn level(&self) -> Amplitude;
}

/// A sounding voice and the id the allocator knows it by.
#[derive(Debug, Clone)]
struct Slot<V> {
    id: VoiceId,
    voice: V,
}

/// A fixed set of voices and the [`VoiceAllocator`] that commands them.
///
/// Give it messages and it starts, releases and cuts the right voices for you. It keeps as many
/// voices as the polyphony and never allocates after it is made. Sounding voices are kept in the
/// order they started.
///
/// # Examples
///
/// Two voices; two notes are played and one let go:
///
/// ```
/// # use tutti_midi1::{MidiChannel, channel_voice::NoteNumber};
/// # use tutti_ump::midi2::{ChannelVoice, Velocity};
/// # use tutti_units::{Amplitude, Semitones};
/// # use tutti_voice_allocation::*;
/// # struct One;
/// # impl Patch for One {
/// #     fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
/// #         spec(VoiceSpec { group: None, scope: 0, tag: 0 });
/// #     }
/// # }
/// # #[derive(Default)]
/// # struct Beep { key: Option<NoteNumber>, released: bool }
/// # impl NoteVoice for Beep {
/// #     type Context = ();
/// #     fn start(&mut self, note: &NoteStart, _: &()) { (self.key, self.released) = (Some(note.key), false); }
/// #     fn retarget(&mut self, key: NoteNumber, _: Semitones, _: Velocity, _: Option<Glide>) { self.key = Some(key); }
/// #     fn tune(&mut self, _: Semitones) {}
/// #     fn release(&mut self, _: Velocity) { self.released = true; }
/// #     fn damp(&mut self) { self.released = true; }
/// #     fn level(&self) -> Amplitude { Amplitude::UNITY }
/// # }
/// # let on = |key| ChannelVoice::note_on(NoteNumber::new(key).unwrap(), Velocity::CENTER);
/// # let channel = MidiChannel::MIN;
/// use core::num::NonZeroUsize;
///
/// let rules = VoiceConfig::poly(NonZeroUsize::new(2).unwrap());
/// let mut table = VoiceTable::new(rules, Beep::default);
///
/// table.receive(channel, on(60), &One, &());
/// table.receive(channel, on(64), &One, &());
/// assert_eq!(table.len(), 2);
///
/// let off = ChannelVoice::note_off(NoteNumber::new(60).unwrap(), Velocity::CENTER);
/// table.receive(channel, off, &One, &());
/// assert_eq!(table.iter().filter(|voice| voice.released).count(), 1);
/// ```
#[derive(Debug)]
pub struct VoiceTable<V: NoteVoice, L = Zones> {
    allocator: VoiceAllocator<L>,
    polyphony: usize,
    active: Vec<Slot<V>>,
    free: Vec<V>,
}

impl<V: NoteVoice + Clone, L: Layout> Clone for VoiceTable<V, L> {
    /// A copy with its lists as roomy as the original's: a derived clone would
    /// shrink them to their length, and a list that grows is an allocation on
    /// the audio thread.
    fn clone(&self) -> Self {
        let mut copy = Self {
            allocator: self.allocator.clone(),
            polyphony: self.polyphony,
            active: Vec::with_capacity(self.polyphony),
            free: Vec::with_capacity(self.polyphony),
        };
        copy.active.extend(self.active.iter().cloned());
        copy.free.extend(self.free.iter().cloned());
        copy
    }
}

impl<V: NoteVoice> VoiceTable<V> {
    /// Creates a table of `rules.polyphony` idle voices, each made by `voice`, with no MPE zone.
    ///
    /// See [`VoiceTable`] for an example.
    pub fn new(rules: VoiceConfig, voice: impl FnMut() -> V) -> Self {
        Self::with_layout(rules, None, voice)
    }
}

impl<V: NoteVoice, L: Layout> VoiceTable<V, L> {
    /// Creates a table whose MPE zones start as `layout`.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_midi1::{MidiChannel, channel_voice::NoteNumber};
    /// # use tutti_ump::midi2::{ChannelVoice, Velocity};
    /// # use tutti_units::{Amplitude, Semitones};
    /// # use tutti_voice_allocation::*;
    /// # struct One;
    /// # impl Patch for One {
    /// #     fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
    /// #         spec(VoiceSpec { group: None, scope: 0, tag: 0 });
    /// #     }
    /// # }
    /// # #[derive(Default)]
    /// # struct Beep { key: Option<NoteNumber>, released: bool }
    /// # impl NoteVoice for Beep {
    /// #     type Context = ();
    /// #     fn start(&mut self, note: &NoteStart, _: &()) { (self.key, self.released) = (Some(note.key), false); }
    /// #     fn retarget(&mut self, key: NoteNumber, _: Semitones, _: Velocity, _: Option<Glide>) { self.key = Some(key); }
    /// #     fn tune(&mut self, _: Semitones) {}
    /// #     fn release(&mut self, _: Velocity) { self.released = true; }
    /// #     fn damp(&mut self) { self.released = true; }
    /// #     fn level(&self) -> Amplitude { Amplitude::UNITY }
    /// # }
    /// # let on = |key| ChannelVoice::note_on(NoteNumber::new(key).unwrap(), Velocity::CENTER);
    /// # let channel = MidiChannel::MIN;
    /// use tutti_mpe::zone::{Configuration, Kind, MemberCount};
    ///
    /// let count = MemberCount::new(3).unwrap();
    /// let zones = Zones::from_zone(Configuration::new(Kind::Lower, count).into());
    /// let table = VoiceTable::with_layout(VoiceConfig::default(), Some(zones), Beep::default);
    /// assert_eq!(table.allocator().layout(), Some(&zones));
    /// ```
    pub fn with_layout(
        rules: VoiceConfig,
        layout: Option<L>,
        mut voice: impl FnMut() -> V,
    ) -> Self {
        let polyphony = rules.polyphony.get();
        let mut free = Vec::with_capacity(polyphony);
        free.extend((0..polyphony).map(|_| voice()));
        Self {
            allocator: VoiceAllocator::with_layout(rules, layout),
            polyphony,
            active: Vec::with_capacity(polyphony),
            free,
        }
    }

    /// Returns the allocator, to read its channel state.
    #[must_use]
    pub fn allocator(&self) -> &VoiceAllocator<L> {
        &self.allocator
    }

    /// Forgets every note, pedal and key that is down, and keeps the controllers.
    ///
    /// This is [`VoiceAllocator::forget_notes`]. The sounding voices are yours to end, with
    /// [`clear`](Self::clear) or [`release_all`](Self::release_all).
    pub fn forget_notes(&mut self) {
        self.allocator.forget_notes();
    }

    /// Creates a table of idle voices with this one's channel settings and none of its notes.
    ///
    /// The copy has the same controllers, wheels and tunings. Each of its voices is made by
    /// `voice`.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_midi1::{MidiChannel, channel_voice::NoteNumber};
    /// # use tutti_ump::midi2::{ChannelVoice, Velocity};
    /// # use tutti_units::{Amplitude, Semitones};
    /// # use tutti_voice_allocation::*;
    /// # struct One;
    /// # impl Patch for One {
    /// #     fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
    /// #         spec(VoiceSpec { group: None, scope: 0, tag: 0 });
    /// #     }
    /// # }
    /// # #[derive(Default)]
    /// # struct Beep { key: Option<NoteNumber>, released: bool }
    /// # impl NoteVoice for Beep {
    /// #     type Context = ();
    /// #     fn start(&mut self, note: &NoteStart, _: &()) { (self.key, self.released) = (Some(note.key), false); }
    /// #     fn retarget(&mut self, key: NoteNumber, _: Semitones, _: Velocity, _: Option<Glide>) { self.key = Some(key); }
    /// #     fn tune(&mut self, _: Semitones) {}
    /// #     fn release(&mut self, _: Velocity) { self.released = true; }
    /// #     fn damp(&mut self) { self.released = true; }
    /// #     fn level(&self) -> Amplitude { Amplitude::UNITY }
    /// # }
    /// # let on = |key| ChannelVoice::note_on(NoteNumber::new(key).unwrap(), Velocity::CENTER);
    /// # let channel = MidiChannel::MIN;
    /// let mut table = VoiceTable::new(VoiceConfig::default(), Beep::default);
    /// table.receive(channel, on(60), &One, &());
    ///
    /// let copy = table.fork(Beep::default);
    /// assert_eq!((table.len(), copy.len()), (1, 0));
    /// ```
    #[must_use]
    pub fn fork(&self, mut voice: impl FnMut() -> V) -> Self {
        let mut copy = Self {
            allocator: self.allocator.clone(),
            polyphony: self.polyphony,
            active: Vec::with_capacity(self.polyphony),
            free: Vec::with_capacity(self.polyphony),
        };
        copy.free.extend((0..self.polyphony).map(|_| voice()));
        copy.allocator.forget_notes();
        copy
    }

    /// Reads one channel message and carries out what the allocator says.
    ///
    /// See [`VoiceTable`] for an example.
    pub fn receive<P: Patch + ?Sized>(
        &mut self,
        channel: MidiChannel,
        message: ChannelVoice,
        patch: &P,
        context: &V::Context,
    ) {
        self.receive_silencing(channel, message, patch, context, |_| {});
    }

    /// Reads one channel message, and tells `silenced` of each voice that is taken from its note.
    ///
    /// `silenced` gets each voice that a new note steals, before its [`start`](NoteVoice::start),
    /// and each voice that is cut. This is the last moment its note can still be heard, so fade it
    /// out here. A voice that had already ended is not given.
    ///
    /// # Examples
    ///
    /// With one voice, a second note takes it:
    ///
    /// ```
    /// # use tutti_midi1::{MidiChannel, channel_voice::NoteNumber};
    /// # use tutti_ump::midi2::{ChannelVoice, Velocity};
    /// # use tutti_units::{Amplitude, Semitones};
    /// # use tutti_voice_allocation::*;
    /// # struct One;
    /// # impl Patch for One {
    /// #     fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
    /// #         spec(VoiceSpec { group: None, scope: 0, tag: 0 });
    /// #     }
    /// # }
    /// # #[derive(Default)]
    /// # struct Beep { key: Option<NoteNumber>, released: bool }
    /// # impl NoteVoice for Beep {
    /// #     type Context = ();
    /// #     fn start(&mut self, note: &NoteStart, _: &()) { (self.key, self.released) = (Some(note.key), false); }
    /// #     fn retarget(&mut self, key: NoteNumber, _: Semitones, _: Velocity, _: Option<Glide>) { self.key = Some(key); }
    /// #     fn tune(&mut self, _: Semitones) {}
    /// #     fn release(&mut self, _: Velocity) { self.released = true; }
    /// #     fn damp(&mut self) { self.released = true; }
    /// #     fn level(&self) -> Amplitude { Amplitude::UNITY }
    /// # }
    /// # let on = |key| ChannelVoice::note_on(NoteNumber::new(key).unwrap(), Velocity::CENTER);
    /// # let channel = MidiChannel::MIN;
    /// use core::num::NonZeroUsize;
    ///
    /// let mut table = VoiceTable::new(VoiceConfig::poly(NonZeroUsize::MIN), Beep::default);
    /// table.receive(channel, on(60), &One, &());
    ///
    /// let mut taken = None;
    /// table.receive_silencing(channel, on(64), &One, &(), |voice| taken = voice.key);
    /// assert_eq!(taken, NoteNumber::new(60));
    /// ```
    pub fn receive_silencing<P: Patch + ?Sized>(
        &mut self,
        channel: MidiChannel,
        message: ChannelVoice,
        patch: &P,
        context: &V::Context,
        silenced: impl FnMut(&mut V),
    ) {
        let active = &self.active;
        let commands = self
            .allocator
            .receive(channel, message, patch, |id| level(active, id));
        execute_silencing(
            &mut self.active,
            &mut self.free,
            commands,
            context,
            silenced,
        );
    }

    /// Reads a MIDI 1.0 channel message as the MIDI 2.0 one that [`receive`](Self::receive) takes.
    ///
    /// This is [`VoiceAllocator::translate`]; see there for an example.
    pub fn translate(
        &mut self,
        channel: MidiChannel,
        message: channel_voice::Message,
    ) -> Option<ChannelVoice> {
        self.allocator.translate(channel, message)
    }

    /// Silences every voice and returns the allocator to its power-up condition.
    ///
    /// Do this on a System Reset. See [`VoiceAllocator::reset`].
    pub fn reset(&mut self) {
        self.clear();
        self.allocator.reset();
    }

    /// Carries out a Universal System Exclusive message and returns the reply to send, if any.
    ///
    /// See [`VoiceAllocator::apply_universal`] for what each message does.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_midi1::{MidiChannel, channel_voice::NoteNumber};
    /// # use tutti_ump::midi2::{ChannelVoice, Velocity};
    /// # use tutti_units::{Amplitude, Semitones};
    /// # use tutti_voice_allocation::*;
    /// # struct One;
    /// # impl Patch for One {
    /// #     fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
    /// #         spec(VoiceSpec { group: None, scope: 0, tag: 0 });
    /// #     }
    /// # }
    /// # #[derive(Default)]
    /// # struct Beep { key: Option<NoteNumber>, released: bool }
    /// # impl NoteVoice for Beep {
    /// #     type Context = ();
    /// #     fn start(&mut self, note: &NoteStart, _: &()) { (self.key, self.released) = (Some(note.key), false); }
    /// #     fn retarget(&mut self, key: NoteNumber, _: Semitones, _: Velocity, _: Option<Glide>) { self.key = Some(key); }
    /// #     fn tune(&mut self, _: Semitones) {}
    /// #     fn release(&mut self, _: Velocity) { self.released = true; }
    /// #     fn damp(&mut self) { self.released = true; }
    /// #     fn level(&self) -> Amplitude { Amplitude::UNITY }
    /// # }
    /// # let on = |key| ChannelVoice::note_on(NoteNumber::new(key).unwrap(), Velocity::CENTER);
    /// # let channel = MidiChannel::MIN;
    /// use tutti_universal_sysex::universal::NonRealTime;
    /// use tutti_universal_sysex::{Addressed, Recipient, Universal, gm};
    ///
    /// let mut table = VoiceTable::new(VoiceConfig::default(), Beep::default);
    /// table.receive(channel, on(60), &One, &());
    ///
    /// let reset = Addressed {
    ///     device_id: Recipient::AllCall,
    ///     message: Universal::NonRealTime(NonRealTime::GeneralMidi(gm::Mode::SystemOn)),
    /// };
    /// assert!(table.apply_universal(reset, &()).is_none());
    /// assert!(table.is_empty());
    /// ```
    pub fn apply_universal(&mut self, heard: Addressed, context: &V::Context) -> Option<Addressed> {
        self.apply_universal_silencing(heard, context, |_| {})
    }

    /// Carries out a Universal message, and tells `silenced` of each voice it cuts.
    ///
    /// A General MIDI System message mutes every note (General MIDI 2 section 4.9). This is
    /// [`apply_universal`](Self::apply_universal) with the hook of
    /// [`receive_silencing`](Self::receive_silencing); see those for examples.
    pub fn apply_universal_silencing(
        &mut self,
        heard: Addressed,
        context: &V::Context,
        silenced: impl FnMut(&mut V),
    ) -> Option<Addressed> {
        let response = self.allocator.apply_universal(heard);
        execute_silencing(
            &mut self.active,
            &mut self.free,
            response.commands,
            context,
            silenced,
        );
        response.reply
    }

    /// Stores `table` as tuning program `program` of `bank`, without moving any sounding note.
    ///
    /// # Errors
    ///
    /// Returns [`NoSuchTuning`] if there is no such bank or program. See
    /// [`VoiceAllocator::store_tuning`] for an example.
    pub fn store_tuning(
        &mut self,
        bank: U7,
        program: U7,
        table: KeyTable,
    ) -> Result<(), NoSuchTuning> {
        self.allocator.store_tuning(bank, program, table)
    }

    /// Sets the MPE zones and carries out what the allocator says.
    ///
    /// See [`VoiceAllocator::set_layout`] for an example.
    pub fn set_layout(&mut self, layout: Option<L>, context: &V::Context) {
        let commands = self.allocator.set_layout(layout);
        execute(&mut self.active, &mut self.free, commands, context);
    }

    /// Notes an Active Sensing message at `now`, and carries out what the allocator says.
    ///
    /// See [`VoiceAllocator::receive_active_sensing`] for an example.
    pub fn receive_active_sensing(&mut self, now: Instant, context: &V::Context) {
        let commands = self.allocator.receive_active_sensing(now);
        execute(&mut self.active, &mut self.free, commands, context);
    }

    /// Notes other input at `now`, and carries out what the allocator says.
    ///
    /// See [`VoiceAllocator::receive_active_sensing`] for an example.
    pub fn receive_other(&mut self, now: Instant, context: &V::Context) {
        let commands = self.allocator.receive_other(now);
        execute(&mut self.active, &mut self.free, commands, context);
    }

    /// Releases every voice if the input has been silent too long at `now`.
    ///
    /// Call it at [`deadline`](VoiceAllocator::deadline). See
    /// [`VoiceAllocator::receive_active_sensing`] for an example.
    pub fn on_timeout(&mut self, now: Instant, context: &V::Context) {
        let commands = self.allocator.on_timeout(now);
        execute(&mut self.active, &mut self.free, commands, context);
    }

    /// Returns `true` if no voice is sounding.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.active.is_empty()
    }

    /// Returns how many voices are sounding.
    #[must_use]
    pub fn len(&self) -> usize {
        self.active.len()
    }

    /// Returns the sounding voices, in the order they started.
    pub fn iter(
        &self,
    ) -> impl DoubleEndedIterator<Item = &V> + ExactSizeIterator + core::iter::FusedIterator {
        self.active.iter().map(|s| &s.voice)
    }

    /// Returns every voice of the table, the sounding ones first.
    ///
    /// Use it to give each voice something whether it sounds or not, such as the sounds it reads.
    pub fn voices_mut(&mut self) -> impl Iterator<Item = &mut V> {
        let sounding = self.active.iter_mut().map(|slot| &mut slot.voice);
        sounding.chain(&mut self.free)
    }

    /// Keeps the sounding voices for which `keep` answers `true` and frees the others.
    ///
    /// `keep` also gets the allocator, to render the voice by. Call it for each block of sound, and
    /// answer `false` once a voice has finished. The others stay in order.
    ///
    /// # Examples
    ///
    /// Free the released voices:
    ///
    /// ```
    /// # use tutti_midi1::{MidiChannel, channel_voice::NoteNumber};
    /// # use tutti_ump::midi2::{ChannelVoice, Velocity};
    /// # use tutti_units::{Amplitude, Semitones};
    /// # use tutti_voice_allocation::*;
    /// # struct One;
    /// # impl Patch for One {
    /// #     fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
    /// #         spec(VoiceSpec { group: None, scope: 0, tag: 0 });
    /// #     }
    /// # }
    /// # #[derive(Default)]
    /// # struct Beep { key: Option<NoteNumber>, released: bool }
    /// # impl NoteVoice for Beep {
    /// #     type Context = ();
    /// #     fn start(&mut self, note: &NoteStart, _: &()) { (self.key, self.released) = (Some(note.key), false); }
    /// #     fn retarget(&mut self, key: NoteNumber, _: Semitones, _: Velocity, _: Option<Glide>) { self.key = Some(key); }
    /// #     fn tune(&mut self, _: Semitones) {}
    /// #     fn release(&mut self, _: Velocity) { self.released = true; }
    /// #     fn damp(&mut self) { self.released = true; }
    /// #     fn level(&self) -> Amplitude { Amplitude::UNITY }
    /// # }
    /// # let on = |key| ChannelVoice::note_on(NoteNumber::new(key).unwrap(), Velocity::CENTER);
    /// # let channel = MidiChannel::MIN;
    /// let mut table = VoiceTable::new(VoiceConfig::default(), Beep::default);
    /// table.receive(channel, on(60), &One, &());
    /// table.release_all();
    ///
    /// table.retain(|voice, _allocator| !voice.released);
    /// assert!(table.is_empty());
    /// ```
    pub fn retain(&mut self, mut keep: impl FnMut(&mut V, &VoiceAllocator<L>) -> bool) {
        let mut i = 0;
        while i < self.active.len() {
            if keep(&mut self.active[i].voice, &self.allocator) {
                i += 1;
            } else {
                let slot = self.active.remove(i);
                self.free.push(slot.voice);
            }
        }
    }

    /// Lets every voice go into its release, whatever kept it sounding.
    ///
    /// See [`retain`](Self::retain) for an example.
    pub fn release_all(&mut self) {
        for slot in &mut self.active {
            slot.voice.release(Velocity::CENTER);
        }
    }

    /// Silences every voice at once.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_midi1::{MidiChannel, channel_voice::NoteNumber};
    /// # use tutti_ump::midi2::{ChannelVoice, Velocity};
    /// # use tutti_units::{Amplitude, Semitones};
    /// # use tutti_voice_allocation::*;
    /// # struct One;
    /// # impl Patch for One {
    /// #     fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
    /// #         spec(VoiceSpec { group: None, scope: 0, tag: 0 });
    /// #     }
    /// # }
    /// # #[derive(Default)]
    /// # struct Beep { key: Option<NoteNumber>, released: bool }
    /// # impl NoteVoice for Beep {
    /// #     type Context = ();
    /// #     fn start(&mut self, note: &NoteStart, _: &()) { (self.key, self.released) = (Some(note.key), false); }
    /// #     fn retarget(&mut self, key: NoteNumber, _: Semitones, _: Velocity, _: Option<Glide>) { self.key = Some(key); }
    /// #     fn tune(&mut self, _: Semitones) {}
    /// #     fn release(&mut self, _: Velocity) { self.released = true; }
    /// #     fn damp(&mut self) { self.released = true; }
    /// #     fn level(&self) -> Amplitude { Amplitude::UNITY }
    /// # }
    /// # let on = |key| ChannelVoice::note_on(NoteNumber::new(key).unwrap(), Velocity::CENTER);
    /// # let channel = MidiChannel::MIN;
    /// let mut table = VoiceTable::new(VoiceConfig::default(), Beep::default);
    /// table.receive(channel, on(60), &One, &());
    /// table.clear();
    /// assert!(table.is_empty());
    /// ```
    pub fn clear(&mut self) {
        while let Some(slot) = self.active.pop() {
            self.free.push(slot.voice);
        }
    }
}

/// The level of voice `id`, `None` once it has ended. `active` is in id order,
/// so it is a binary search.
fn level<V: NoteVoice>(active: &[Slot<V>], id: VoiceId) -> Option<Amplitude> {
    let i = active.binary_search_by_key(&id, |s| s.id).ok()?;
    Some(active[i].voice.level())
}

fn slot<V>(active: &mut [Slot<V>], id: VoiceId) -> Option<&mut V> {
    let i = active.binary_search_by_key(&id, |s| s.id).ok()?;
    Some(&mut active[i].voice)
}

/// Takes the voice out of play, keeping the others in order.
fn take<V>(active: &mut Vec<Slot<V>>, id: VoiceId) -> Option<V> {
    let i = active.binary_search_by_key(&id, |s| s.id).ok()?;
    Some(active.remove(i).voice)
}

/// Carries out what the allocator said, in order. A command that names a voice
/// that has ended is ignored, as the allocator's contract says.
fn execute<V: NoteVoice>(
    active: &mut Vec<Slot<V>>,
    free: &mut Vec<V>,
    commands: &[VoiceCommand],
    context: &V::Context,
) {
    execute_silencing(active, free, commands, context, |_| {});
}

/// [`execute`], telling `silenced` of each voice a start takes from another note or a cut takes
/// from its own.
fn execute_silencing<V: NoteVoice>(
    active: &mut Vec<Slot<V>>,
    free: &mut Vec<V>,
    commands: &[VoiceCommand],
    context: &V::Context,
    mut silenced: impl FnMut(&mut V),
) {
    for command in commands {
        match *command {
            VoiceCommand::Start {
                id,
                channel,
                key,
                tune,
                velocity,
                spec,
                steal,
                glide,
            } => {
                let voice = steal
                    .and_then(|v| take(active, v))
                    .map(|mut voice| {
                        silenced(&mut voice);
                        voice
                    })
                    .or_else(|| free.pop());
                let Some(mut voice) = voice else { continue };
                voice.start(
                    &NoteStart {
                        channel,
                        key,
                        tune,
                        velocity,
                        spec,
                        glide,
                    },
                    context,
                );
                active.push(Slot { id, voice });
            }
            VoiceCommand::Retarget {
                id,
                key,
                tune,
                velocity,
                glide,
            } => {
                if let Some(voice) = slot(active, id) {
                    voice.retarget(key, tune, velocity, glide);
                }
            }
            VoiceCommand::Tune { id, tune } => {
                if let Some(voice) = slot(active, id) {
                    voice.tune(tune);
                }
            }
            VoiceCommand::Release { id, velocity } => {
                if let Some(voice) = slot(active, id) {
                    voice.release(velocity);
                }
            }
            VoiceCommand::Damp(id) => {
                if let Some(voice) = slot(active, id) {
                    voice.damp();
                }
            }
            VoiceCommand::Recapture(id) => {
                if let Some(voice) = slot(active, id) {
                    voice.recapture();
                }
            }
            VoiceCommand::Cut(id) => {
                if let Some(mut voice) = take(active, id) {
                    silenced(&mut voice);
                    free.push(voice);
                }
            }
            VoiceCommand::Control { id, control } => {
                if let Some(voice) = slot(active, id) {
                    voice.control(control);
                }
            }
            VoiceCommand::ResetControls(id) => {
                if let Some(voice) = slot(active, id) {
                    voice.reset_controls();
                }
            }
            // A channel's bend is the allocator's: an instrument reads it back
            // each chunk (`VoiceAllocator::channel_pitch`), so there is
            // nothing to mirror in a voice. A channel's role is read back the
            // same way (`VoiceAllocator::role`).
            VoiceCommand::Retune { .. } | VoiceCommand::Role { .. } => {}
        }
    }
}
