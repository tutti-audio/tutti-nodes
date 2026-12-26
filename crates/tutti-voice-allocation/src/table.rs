//! The voices an instrument sounds, in the slots the note logic decides.
//!
//! [`VoiceTable`] owns a [`VoiceAllocator`] and the voices it commands. A message
//! goes in; the allocator's [`VoiceCommand`]s are carried out, in order, on
//! the slots, which a [`NoteVoice`] fills. The table is sized at construction
//! to the polyphony and never allocates afterwards.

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

/// What a voice is told when a note starts it: [`VoiceCommand::Start`] without
/// the slot bookkeeping.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoteStart {
    /// Its channel.
    pub channel: MidiChannel,
    /// Its key.
    pub key: NoteNumber,
    /// How far the key sounds from its equal-tempered pitch.
    pub tune: Semitones,
    /// The strike's velocity, at least 1.
    pub velocity: Velocity,
    /// What the patch said.
    pub spec: VoiceSpec,
    /// The glide it starts with, if any.
    pub glide: Option<Glide>,
}

/// A voice a note plays: what [`VoiceTable`] asks of its voices.
///
/// A voice is built once, idle, and reused: `start` makes it sound a note
/// again. No method may allocate on the audio thread.
pub trait NoteVoice {
    /// What `start` reads besides the note (a SoundFont for a sampler's
    /// voices, `()` for none).
    type Context: ?Sized;

    /// Begins `note`, from the top of its envelope.
    fn start(&mut self, note: &NoteStart, context: &Self::Context);

    /// Moves to a new key without a new attack (legato, or Portamento Control). A
    /// voice that is releasing leaves its release.
    fn retarget(
        &mut self,
        key: NoteNumber,
        tune: Semitones,
        velocity: Velocity,
        glide: Option<Glide>,
    );

    /// Moves the key's tuning off equal temperament, with no new attack.
    fn tune(&mut self, tune: Semitones);

    /// Lets the note go into its release.
    fn release(&mut self, velocity: Velocity);

    /// Lets the note go into a short release of the voice's own choosing,
    /// whatever keeps it open.
    fn damp(&mut self);

    /// The damper caught a releasing voice (see [`VoiceCommand::Recapture`]).
    /// A voice with no sustain level to return to ignores it.
    fn recapture(&mut self) {}

    /// A per-note controller took a value. A voice without them ignores it.
    fn control(&mut self, _control: NoteControl) {}

    /// The per-note controllers return to their defaults.
    fn reset_controls(&mut self) {}

    /// The envelope level now: what the allocator's quietest steal asks.
    fn level(&self) -> Amplitude;
}

/// A sounding voice and the id the allocator knows it by.
#[derive(Debug, Clone)]
struct Slot<V> {
    id: VoiceId,
    voice: V,
}

/// The voices of an instrument and the [`VoiceAllocator`] that commands them.
///
/// `active` is in id order (the order the voices started, which the
/// allocator's ids follow), `free` holds the idle rest. Both are sized to the
/// polyphony at construction, so nothing here allocates afterwards.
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
    /// A table of `rules.polyphony` idle voices, each made by `voice`, in no
    /// zone, whose zones are MPE 1.1's.
    pub fn new(rules: VoiceConfig, voice: impl FnMut() -> V) -> Self {
        Self::with_layout(rules, None, voice)
    }
}

impl<V: NoteVoice, L: Layout> VoiceTable<V, L> {
    /// [`new`](VoiceTable::new) with `layout` as the zones, under their rules
    /// ([`VoiceAllocator::with_layout`]).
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

    /// The note logic, for its channel state.
    #[must_use]
    pub fn allocator(&self) -> &VoiceAllocator<L> {
        &self.allocator
    }

    /// Forgets every note, pedal and key that is down (see
    /// [`VoiceAllocator::forget_notes`]), keeping the channels' controllers.
    /// The sounding voices are the caller's to end: [`clear`](Self::clear) or
    /// [`release_all`](Self::release_all).
    pub fn forget_notes(&mut self) {
        self.allocator.forget_notes();
    }

    /// A table of idle voices, each made by `voice`, that keeps this one's
    /// channel state (controllers, wheels, tunings) and none of its notes.
    /// The allocator is never moved under sounding voices: the copy has none.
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

    /// Hands one channel voice message to the allocator and carries out what
    /// it says.
    pub fn receive<P: Patch + ?Sized>(
        &mut self,
        channel: MidiChannel,
        message: ChannelVoice,
        patch: &P,
        context: &V::Context,
    ) {
        self.receive_silencing(channel, message, patch, context, |_| {});
    }

    /// [`receive`](Self::receive), telling `silenced` of each sounding voice taken from its note
    /// at once: by a new note that steals it, before that voice's [`start`](NoteVoice::start),
    /// or by a [`VoiceCommand::Cut`] (All Sound Off, a note of its exclusive percussion group, a
    /// General MIDI System message). It is the last moment the note can still be rendered, to
    /// fade it out. A voice that ended before is not told.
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

    /// Reads a MIDI 1.0 Channel Voice message as the MIDI 2.0 one [`receive`](Self::receive)
    /// takes ([`VoiceAllocator::translate`]).
    pub fn translate(
        &mut self,
        channel: MidiChannel,
        message: channel_voice::Message,
    ) -> Option<ChannelVoice> {
        self.allocator.translate(channel, message)
    }

    /// Silences every voice at once and returns the allocator to its power-up condition
    /// ([`VoiceAllocator::reset`]), as a System Reset asks.
    pub fn reset(&mut self) {
        self.clear();
        self.allocator.reset();
    }

    /// Hands a Universal System Exclusive message to the allocator and carries
    /// out what it says. Returns the message for the caller to send back
    /// ([`Response::reply`](crate::Response::reply)).
    pub fn apply_universal(&mut self, heard: Addressed, context: &V::Context) -> Option<Addressed> {
        self.apply_universal_silencing(heard, context, |_| {})
    }

    /// [`apply_universal`](Self::apply_universal), telling `silenced` of each voice the message
    /// cuts, as [`receive_silencing`](Self::receive_silencing) does: a General MIDI System
    /// message mutes every note (General MIDI 2 section 4.9).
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

    /// Stores `table` as tuning program `program` of `bank`, without changing a sounding
    /// note: the tunings an instrument is built with
    /// ([`VoiceAllocator::store_tuning`]).
    ///
    /// # Errors
    ///
    /// [`NoSuchTuning`] when the core has no such bank or program.
    pub fn store_tuning(
        &mut self,
        bank: U7,
        program: U7,
        table: KeyTable,
    ) -> Result<(), NoSuchTuning> {
        self.allocator.store_tuning(bank, program, table)
    }

    /// Takes `layout` as the zones and carries out what the allocator says
    /// ([`VoiceAllocator::set_layout`]).
    pub fn set_layout(&mut self, layout: Option<L>, context: &V::Context) {
        let commands = self.allocator.set_layout(layout);
        execute(&mut self.active, &mut self.free, commands, context);
    }

    /// An Active Sensing arrived at `now`
    /// ([`VoiceAllocator::receive_active_sensing`]).
    pub fn receive_active_sensing(&mut self, now: Instant, context: &V::Context) {
        let commands = self.allocator.receive_active_sensing(now);
        execute(&mut self.active, &mut self.free, commands, context);
    }

    /// Any other input arrived at `now` ([`VoiceAllocator::receive_other`]).
    pub fn receive_other(&mut self, now: Instant, context: &V::Context) {
        let commands = self.allocator.receive_other(now);
        execute(&mut self.active, &mut self.free, commands, context);
    }

    /// Releases every voice when the input has been silent too long at `now`
    /// ([`VoiceAllocator::on_timeout`], at
    /// [`deadline`](VoiceAllocator::deadline)).
    pub fn on_timeout(&mut self, now: Instant, context: &V::Context) {
        let commands = self.allocator.on_timeout(now);
        execute(&mut self.active, &mut self.free, commands, context);
    }

    /// Whether no voice is sounding.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.active.is_empty()
    }

    /// How many voices are sounding.
    #[must_use]
    pub fn len(&self) -> usize {
        self.active.len()
    }

    /// The sounding voices, in the order they started.
    pub fn iter(
        &self,
    ) -> impl DoubleEndedIterator<Item = &V> + ExactSizeIterator + core::iter::FusedIterator {
        self.active.iter().map(|s| &s.voice)
    }

    /// Every voice the table has, the sounding ones first and then the idle ones: for what each
    /// is given whether it sounds or not, such as what it reads from.
    pub fn voices_mut(&mut self) -> impl Iterator<Item = &mut V> {
        let sounding = self.active.iter_mut().map(|slot| &mut slot.voice);
        sounding.chain(&mut self.free)
    }

    /// Calls `keep` on each sounding voice, with the allocator's state to
    /// render it by, and returns the ones it answers `false` for to the free
    /// list, the others in order.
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

    /// Lets every voice go into its release, whatever keeps it open.
    pub fn release_all(&mut self) {
        for slot in &mut self.active {
            slot.voice.release(Velocity::CENTER);
        }
    }

    /// Silences every voice at once.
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
