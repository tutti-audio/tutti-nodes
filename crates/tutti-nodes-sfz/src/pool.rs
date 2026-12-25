//! The voices of the node, and what carries out selection's orders on them.

use std::sync::Arc;

use tutti_buffers::Float;
use tutti_dsp_sample::SamplePoint;
use tutti_midi1::MidiChannel;
use tutti_rt_metrics::SharedCounter;
use tutti_sfz::{Bank, NoteRecord, Orders, Strike, Voice, VoiceSettings};
use tutti_sfz_file::RegionIndex;
use tutti_units::Losses;

use crate::load::LoadedSfz;

/// The voices made beyond the node's, for those turned off and still fading.
const FADING: usize = 16;

/// What a voice was started for.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sounding {
    pub(crate) record: NoteRecord,
    pub(crate) region: RegionIndex,
    pub(crate) channel: MidiChannel,
    released: bool,
    /// Turned off: it fades as its region says and no longer counts against the voices.
    off: bool,
    /// Whether it has rendered a frame.
    pub(crate) heard: bool,
}

impl Sounding {
    pub(crate) fn new(strike: &Strike) -> Self {
        Self {
            record: strike.record,
            region: strike.region,
            channel: strike.note.channel,
            released: false,
            off: false,
            heard: false,
        }
    }
}

/// One voice and, while it sounds, what for.
#[derive(Debug)]
pub(crate) struct Slot<F: Float> {
    pub(crate) voice: Voice<F>,
    pub(crate) sounding: Option<Sounding>,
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
    limit: usize,
}

impl<F: Float + SamplePoint<F>> Pool<F> {
    pub(crate) fn new(voices: usize, settings: VoiceSettings) -> Self {
        let slots = (0..voices + FADING)
            .map(|_| Slot {
                voice: Voice::new(settings),
                sounding: None,
            })
            .collect();
        Self {
            slots,
            limit: voices,
        }
    }

    /// A voice for another strike, if one is left.
    pub(crate) fn free(&mut self) -> Option<&mut Slot<F>> {
        let counted = self
            .slots
            .iter()
            .filter(|slot| slot.sounding.is_some_and(|s| !s.off))
            .count();
        if counted >= self.limit {
            return None;
        }
        self.slots.iter_mut().find(|slot| slot.sounding.is_none())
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
    pub(crate) pending: Vec<Pending>,
    limit: usize,
    /// How many of them came before the turn-offs being asked for.
    before: usize,
}

impl Strikes {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            pending: Vec::with_capacity(limit),
            limit,
            before: 0,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.pending.clear();
        self.before = 0;
    }
}

/// Carries out the orders of one call to the selector on the pool.
pub(crate) struct Carry<'a, F: Float> {
    pub(crate) pool: &'a mut Pool<F>,
    pub(crate) strikes: &'a mut Strikes,
    pub(crate) loaded: &'a Arc<LoadedSfz<F>>,
    pub(crate) unvoiced: &'a SharedCounter<Losses>,
}

impl<F: Float + SamplePoint<F>> Orders for Carry<'_, F> {
    /// Keeps the strike for later, and turns off what its group turns off (`off_by`). It is
    /// done here and not in [`choke`](Orders::choke), so that a strike the message has no room
    /// for turns nothing off.
    fn start(&mut self, strike: Strike) {
        let Self {
            pool,
            strikes,
            loaded,
            unvoiced,
        } = self;
        if strikes.pending.len() >= strikes.limit {
            unvoiced.add(Losses::refused(1));
            return;
        }
        let bank = &loaded.bank;
        let group = bank
            .region(strike.region)
            .map_or(0, |region| region.lifecycle.group);
        let choked = |index| {
            group != 0
                && bank
                    .region(index)
                    .is_some_and(|region| region.lifecycle.off_by == group)
        };
        if group != 0 {
            for slot in &mut pool.slots {
                if slot.sounding.is_some_and(|s| choked(s.region)) {
                    slot.turn_off(bank);
                }
            }
            for earlier in &mut strikes.pending[..strikes.before] {
                earlier.off |= choked(earlier.strike.region);
            }
        }
        strikes.pending.push(Pending { strike, off: false });
    }

    fn release(&mut self, record: NoteRecord, region: RegionIndex) {
        let bank = &self.loaded.bank;
        for slot in &mut self.pool.slots {
            if let Some(sounding) = &mut slot.sounding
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
            if slot.sounding.is_some_and(|s| s.region == region) {
                slot.turn_off(bank);
            }
        }
        for pending in &mut self.strikes.pending {
            pending.off |= pending.strike.region == region;
        }
    }

    /// The strikes after this call are of a later turn than those before it.
    fn choke(&mut self, _: i32) {
        self.strikes.before = self.strikes.pending.len();
    }
}
