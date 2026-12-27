//! The voices of the node, and what carries out selection's orders on them.

use core::num::NonZeroUsize;

use tutti_buffers::Float;
use tutti_dsp_sample::SamplePoint;
use tutti_midi1::channel_voice::NoteNumber;
use tutti_midi1::{MidiChannel, U7};
use tutti_rt_metrics::SharedCounterWriter;
use tutti_sfz::{
    Bank, Inputs, InstrumentState, NoteRecord, Orders, SincTables, SoundingVoice, Strike, Voice,
    VoiceSettings, Window, World,
};
use tutti_sfz_file::RegionIndex;
use tutti_units::{Amplitude, Losses};

use crate::device::Read;
use crate::load::LoadedSfz;
use crate::room::Room;

/// The voices made beyond the node's, for those turned off and still fading.
const FADING: usize = 16;

/// What a voice was started for.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sounding {
    pub(crate) record: NoteRecord,
    pub(crate) region: RegionIndex,
    pub(crate) channel: MidiChannel,
    /// The place of the file that started it.
    pub(crate) place: usize,
    /// The note whose pitch the device tunes it with.
    pub(crate) note: Option<u32>,
    /// The note's key and velocity, which a polyphony limit reads.
    pub(crate) key: NoteNumber,
    velocity: U7,
    /// Larger for a voice started later.
    age: u64,
    released: bool,
    /// Turned off: it fades as its region says and no longer counts against the voices.
    off: bool,
    /// Whether it has rendered a frame.
    pub(crate) heard: bool,
}

impl Sounding {
    /// What a polyphony limit sees of it, at `level`.
    fn limited(&self, level: Amplitude) -> SoundingVoice {
        SoundingVoice {
            region: self.region,
            key: self.key,
            velocity: self.velocity,
            released: self.released,
            level,
            age_order: self.age,
            gives_way: false,
        }
    }

    fn new(strike: &Strike, age: u64, place: usize) -> Self {
        Self {
            record: strike.record,
            region: strike.region,
            channel: strike.note.channel,
            place,
            note: None,
            key: strike.note.key,
            velocity: strike.note.velocity,
            age,
            released: false,
            off: false,
            heard: false,
        }
    }
}

/// What a voice reads beside its bank and its own pages.
pub(crate) struct Sources<'a, W, F> {
    pub(crate) instrument: &'a InstrumentState,
    pub(crate) world: &'a W,
    pub(crate) sinc: &'a SincTables<F>,
}

impl<'a, W, F> Sources<'a, W, F> {
    /// The voice's inputs, with its pages in `window`.
    pub(crate) fn through(self, window: &'a Window) -> Inputs<'a, W, F> {
        Inputs {
            instrument: self.instrument,
            world: self.world,
            sinc: self.sinc,
            window,
        }
    }
}

/// One voice and, while it sounds, what for.
#[derive(Debug)]
pub(crate) struct Slot<F: Float> {
    pub(crate) voice: Voice<F>,
    /// What of [`Voice::missing`] the node's readings have.
    pub(crate) counted: usize,
    pub(crate) sounding: Option<Sounding>,
    /// What the device last said of the note the voice sounds.
    pub(crate) read: Option<Read>,
}

impl<F: Float + SamplePoint<F>> Slot<F> {
    fn turn_off(&mut self, bank: &Bank) {
        if let Some(sounding) = &mut self.sounding
            && !sounding.off
        {
            sounding.off = true;
            self.voice.turn_off(bank);
            self.free_if_ended();
        }
    }

    pub(crate) fn free_if_ended(&mut self) {
        if self.voice.is_ended() {
            self.sounding = None;
        }
    }
}

/// The voices: the node's own number and [`FADING`] more, all made at once.
#[derive(Debug)]
pub(crate) struct Pool<F: Float> {
    pub(crate) slots: Box<[Slot<F>]>,
    /// The most voices that sound and are not turned off.
    pub(crate) limit: usize,
    /// The age of the next voice to start.
    pub(crate) next_age: u64,
}

/// The voices a pool for `voices` has, those for the fading among them.
pub(crate) fn pool_size(voices: NonZeroUsize) -> NonZeroUsize {
    voices.saturating_add(FADING)
}

impl<F: Float + SamplePoint<F>> Pool<F> {
    pub(crate) fn new(voices: usize, settings: VoiceSettings) -> Self {
        let slots = (0..voices + FADING)
            .map(|_| Slot {
                voice: Voice::new(settings),
                counted: 0,
                sounding: None,
                read: None,
            })
            .collect();
        Self {
            slots,
            limit: voices,
            next_age: 0,
        }
    }

    /// The voices that sound and are not turned off.
    pub(crate) fn live(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| slot.sounding.is_some_and(|s| !s.off))
            .count()
    }

    /// Which voice to take for a new one: of those `among` accepts, one that is released before
    /// one that is not, then the quietest, then the oldest, as a polyphony limit chooses.
    pub(crate) fn first_to_go(&self, among: impl Fn(&Sounding) -> bool) -> Option<usize> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| {
                let sounding = slot.sounding.filter(|s| among(s))?;
                Some((index, sounding, slot.voice.level().get()))
            })
            .min_by(|(_, a, x), (_, b, y)| {
                b.released
                    .cmp(&a.released)
                    .then(x.total_cmp(y))
                    .then(a.age.cmp(&b.age))
            })
            .map(|(index, ..)| index)
    }

    /// Whether a voice of the file at `place` sounds.
    pub(crate) fn is_sounding(&self, place: usize) -> bool {
        self.slots
            .iter()
            .any(|slot| slot.sounding.is_some_and(|s| s.place == place))
    }

    /// Starts the voice at `index`, which has none, for `pending` of the file at `place`.
    pub(crate) fn start(
        &mut self,
        index: usize,
        pending: &Pending,
        place: usize,
        note: Option<u32>,
        bank: &Bank,
        inputs: &Inputs<'_, impl World, F>,
    ) {
        let slot = &mut self.slots[index];
        slot.voice.start(bank, pending.strike, inputs);
        slot.read = None;
        if pending.off {
            slot.voice.turn_off(bank);
        }
        if !slot.voice.is_ended() {
            slot.sounding = Some(Sounding {
                off: pending.off,
                note,
                ..Sounding::new(&pending.strike, self.next_age, place)
            });
            self.next_age += 1;
        }
    }
}

impl Sounding {
    /// Whether it is turned off and fading.
    pub(crate) fn is_off(&self) -> bool {
        self.off
    }

    /// Whether it was started before the voice of `age`.
    pub(crate) fn is_older_than(&self, age: u64) -> bool {
        self.age < age
    }
}

/// A strike a message asked for, to be started once the message has been selected.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pending {
    pub(crate) strike: Strike,
    /// Whether a later strike or a `stop_loccN` turns it off.
    pub(crate) off: bool,
}

/// The strikes of the message being read, at most as many as the node's voices.
#[derive(Debug)]
pub(crate) struct Strikes {
    pub(crate) pending: Room<Pending>,
    /// How many of them came before the turn-offs being asked for.
    before: usize,
    /// The voices a polyphony limit chooses among. Each is found again by its age: a pool
    /// voice's is below the pool's next, a pending strike's is that next and its place here.
    limited: Room<SoundingVoice>,
}

impl Strikes {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            // The pool's voices and a message's strikes.
            limited: Room::new(limit + FADING + limit),
            pending: Room::new(limit),
            before: 0,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.pending.clear();
        self.before = 0;
    }
}

/// Carries out the orders of one call to a file's selector on the voices of that file.
pub(crate) struct Carry<'a, F: Float> {
    pub(crate) pool: &'a mut Pool<F>,
    pub(crate) strikes: &'a mut Strikes,
    pub(crate) loaded: &'a LoadedSfz<F>,
    /// The place of the file.
    pub(crate) place: usize,
    /// Whether the file is one a newer file has taken over from: it starts nothing a
    /// controller asks for, only what the end of a note does.
    pub(crate) former: bool,
    pub(crate) unvoiced: &'a SharedCounterWriter<Losses>,
}

impl<F: Float + SamplePoint<F>> Carry<'_, F> {
    /// Applies the file's polyphony limits to `strike`: whether it may start, and then which
    /// voices give way to it (left in the strikes' list). A voice `choked` already does not
    /// count.
    fn admits(&mut self, strike: &Strike, choked: impl Fn(RegionIndex) -> bool) -> bool {
        let bank = &self.loaded.bank;
        let strikes = &mut *self.strikes;
        strikes.limited.clear();
        if bank.polyphony_limits().is_empty() {
            return true;
        }
        for slot in &self.pool.slots {
            if let Some(sounding) = slot.sounding
                && sounding.place == self.place
                && !sounding.off
                && !choked(sounding.region)
            {
                // There is room, for this and the next: one entry a slot and one a strike.
                let _ = strikes.limited.push(sounding.limited(slot.voice.level()));
            }
        }
        // Those this message has asked for and not started count as sounding at full level.
        for (index, pending) in strikes.pending.iter().enumerate() {
            if pending.off || (index < strikes.before && choked(pending.strike.region)) {
                continue;
            }
            let age = self.pool.next_age + index as u64;
            let sounding = Sounding::new(&pending.strike, age, self.place);
            let _ = strikes.limited.push(sounding.limited(Amplitude::UNITY));
        }
        bank.admit(
            strike.region,
            strike.note.key,
            strike.note.velocity,
            &mut strikes.limited,
        )
    }

    /// Turns off the voices a limit chose.
    fn give_way(&mut self) {
        let bank = &self.loaded.bank;
        let strikes = &mut *self.strikes;
        for voice in strikes.limited.iter().filter(|voice| voice.gives_way) {
            if let Some(index) = voice.age_order.checked_sub(self.pool.next_age) {
                // Below the number of pending strikes, so it fits.
                strikes.pending[index as usize].off = true;
                continue;
            }
            let of_voice =
                |slot: &&mut Slot<F>| slot.sounding.is_some_and(|s| s.age == voice.age_order);
            if let Some(slot) = self.pool.slots.iter_mut().find(of_voice) {
                slot.turn_off(bank);
            }
        }
    }
}

impl<F: Float + SamplePoint<F>> Orders for Carry<'_, F> {
    /// Keeps the strike for later, and turns off what its group (`off_by`) and the polyphony
    /// limits turn off. The group's turn-offs are done here and not in
    /// [`choke`](Orders::choke), so that a strike the message has no room for, or one a limit
    /// does not let start, turns nothing off.
    fn start(&mut self, strike: Strike) {
        if self.strikes.pending.is_full() {
            self.unvoiced.add(Losses::refused(1));
            return;
        }
        let loaded = self.loaded;
        let bank = &loaded.bank;
        let region = bank.region(strike.region);
        if self.former && region.is_some_and(|region| !region.trigger.on.is_empty()) {
            return;
        }
        let group = bank
            .region(strike.region)
            .map_or(0, |region| region.lifecycle.group);
        let choked = |index| {
            group != 0
                && bank
                    .region(index)
                    .is_some_and(|region| region.lifecycle.off_by == group)
        };
        if !self.admits(&strike, choked) {
            return;
        }
        if group != 0 {
            for slot in &mut self.pool.slots {
                if slot
                    .sounding
                    .is_some_and(|s| s.place == self.place && choked(s.region))
                {
                    slot.turn_off(bank);
                }
            }
            let before = self.strikes.before;
            for earlier in &mut self.strikes.pending[..before] {
                earlier.off |= choked(earlier.strike.region);
            }
        }
        self.give_way();
        // There is room: a full list returned above.
        let _ = self.strikes.pending.push(Pending { strike, off: false });
    }

    fn release(&mut self, record: NoteRecord, region: RegionIndex) {
        let bank = &self.loaded.bank;
        for slot in &mut self.pool.slots {
            if let Some(sounding) = &mut slot.sounding
                && sounding.place == self.place
                && sounding.record == record
                && sounding.region == region
                && !sounding.released
            {
                sounding.released = true;
                slot.voice.release(bank);
                slot.free_if_ended();
            }
        }
    }

    fn stop(&mut self, region: RegionIndex) {
        let bank = &self.loaded.bank;
        for slot in &mut self.pool.slots {
            if slot
                .sounding
                .is_some_and(|s| s.place == self.place && s.region == region)
            {
                slot.turn_off(bank);
            }
        }
        for pending in &mut *self.strikes.pending {
            pending.off |= pending.strike.region == region;
        }
    }

    /// The strikes after this call are of a later turn than those before it.
    fn choke(&mut self, _: i32) {
        self.strikes.before = self.strikes.pending.len();
    }
}
