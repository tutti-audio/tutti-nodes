//! [`Arpeggiator`].

use alloc::vec::Vec;
use core::ops::Range;

use tutti_midi1::channel_voice::NoteNumber;
use tutti_ump::{Group, Ump};
use tutti_units::{Frame, Normalized};

use crate::keys::Strike;
use crate::ledger::Counts;
use crate::step::StepTiming;
use crate::stepper::{Choose, Stepper};

/// The most octaves an [`Arpeggiator`] plays over.
pub const MAX_OCTAVES: u8 = 8;

/// The order an [`Arpeggiator`] plays the keys in.
///
/// Over more than one octave the keys are played octave by octave: all of them, then all of them
/// twelve semitones up, and so on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Pattern {
    /// From the lowest key up.
    #[default]
    Up,
    /// The order of [`Up`](Self::Up) backwards.
    Down,
    /// Up and then down, the highest and the lowest once each.
    UpDown,
    /// In the order the keys were struck.
    AsPlayed,
    /// One of the notes of [`Up`](Self::Up), by the seed and the step's index alone.
    Random,
}

/// The settings of an [`Arpeggiator`].
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct ArpSettings {
    /// The order of the notes.
    pub pattern: Pattern,
    /// The octaves played, from the keys' own up. 0 reads as 1, and more than
    /// [`MAX_OCTAVES`] as that.
    pub octaves: u8,
    /// The length of each note as a fraction of its step, at least one frame.
    pub gate: Normalized,
    /// Whether a chord stays once its keys are up, until the next one.
    pub latch: bool,
}

impl Default for ArpSettings {
    fn default() -> Self {
        Self {
            pattern: Pattern::Up,
            octaves: 1,
            gate: Normalized::clamped(0.5),
            latch: false,
        }
    }
}

/// Plays the keys of one Group one at a time, a step each.
///
/// - **The set** is the keys down and those the Damper or Sostenuto pedal keeps. The pedals
///   are read and not sent on. All Notes Off, All Sound Off and System Reset empty it, the latch
///   with it, and end the sounding note.
/// - **Latched**, a chord stays when its keys are up; a key struck when none is down starts a new
///   one.
/// - **Steps** are a [`StepClock`](crate::StepClock)'s. Free, the first is at the frame of the
///   first key and the sequence starts again with each new set. Synced, step `k` of the pattern
///   is on grid line `k`, so after a seek or a loop wrap it goes on from the new position; the
///   sounding note ends at the jump, and at a stop.
/// - **Each note** has the channel, velocity and protocol of its key, and exactly one Note Off.
///   A note past 127 is left out of the octaves.
/// - **Everything else** goes through: other messages of the Group, and every other Group.
///
/// A span is given as [`begin`](Self::begin), then for each input event in order an
/// [`advance`](Self::advance) to its frame and a [`receive`](Self::receive), then an `advance` to
/// the end. `emit` answers whether it took the packet; its frames never go backwards. After
/// [`new`](Self::new) nothing allocates.
#[derive(Debug)]
pub struct Arpeggiator {
    stepper: Stepper,
    order: Order,
    gate: Normalized,
}

#[derive(Debug)]
struct Order {
    pattern: Pattern,
    octaves: u8,
    seed: u64,
    /// The notes of one pass up. Room for every key in every octave.
    pass: Vec<Strike>,
}

impl Arpeggiator {
    /// An arpeggiator of the keys of `group` that keeps `capacity` of them, with the default
    /// settings; `seed` fixes the [`Pattern::Random`] sequence. Past the capacity the oldest key
    /// is dropped and counted.
    #[must_use]
    pub fn new(group: Group, capacity: usize, seed: u64) -> Self {
        let settings = ArpSettings::default();
        Self {
            stepper: Stepper::new(group, capacity),
            order: Order {
                pattern: settings.pattern,
                octaves: settings.octaves,
                seed,
                pass: Vec::with_capacity(capacity.max(1) * usize::from(MAX_OCTAVES)),
            },
            gate: settings.gate,
        }
    }

    /// Sets the settings of the steps from now on.
    pub fn set_settings(&mut self, settings: ArpSettings) {
        self.order.pattern = settings.pattern;
        self.order.octaves = settings.octaves.clamp(1, MAX_OCTAVES);
        self.gate = settings.gate;
        self.stepper.set_latch(settings.latch);
    }

    /// Starts the frames of `span`: reads the transport's jumps and whether it plays.
    pub fn begin(
        &mut self,
        span: Range<Frame>,
        timing: StepTiming<'_>,
        mut emit: impl FnMut(Frame, Ump) -> bool,
    ) {
        self.stepper.begin(span, timing, &mut emit);
    }

    /// Plays what falls before `to`.
    pub fn advance(
        &mut self,
        to: Frame,
        timing: StepTiming<'_>,
        mut emit: impl FnMut(Frame, Ump) -> bool,
    ) {
        self.stepper
            .advance(to, timing, self.gate, &mut self.order, &mut emit);
    }

    /// Reads the packet at frame `at`.
    pub fn receive(&mut self, at: Frame, packet: Ump, mut emit: impl FnMut(Frame, Ump) -> bool) {
        self.stepper.receive(at, packet, &mut emit);
    }

    /// Whether nothing is sounding or still to come until a key or the transport changes.
    #[must_use]
    pub fn is_idle(&self, timing: StepTiming<'_>) -> bool {
        self.stepper.is_idle(timing)
    }

    /// Gives `emit` what ends every note sounding, those made and those passed through, and
    /// changes nothing: see [`NoteLedger::releases`](crate::NoteLedger::releases).
    pub fn releases(&self, mut emit: impl FnMut(Ump) -> bool) {
        self.stepper.releases(&mut emit);
    }

    /// The most messages [`releases`](Self::releases) gives.
    #[must_use]
    pub fn max_releases(&self) -> usize {
        self.stepper.max_releases()
    }

    /// What was refused, dropped or sent late so far.
    #[must_use]
    pub fn counts(&self) -> Counts {
        self.stepper.counts()
    }
}

impl Choose for Order {
    fn choose(&mut self, notes: &[Strike], index: i64, chosen: &mut Vec<Strike>) {
        self.pass.clear();
        for octave in 0..self.octaves {
            let from = self.pass.len();
            self.pass.extend(notes.iter().filter_map(|note| {
                let key = note.key.get().checked_add(12 * octave)?;
                NoteNumber::new(key).map(|key| Strike { key, ..*note })
            }));
            if self.pattern != Pattern::AsPlayed {
                self.pass[from..].sort_unstable_by_key(|note| (note.key.get(), note.channel.get()));
            }
        }
        let len = self.pass.len() as i64;
        if len == 0 {
            return;
        }
        let place = match self.pattern {
            Pattern::Up | Pattern::AsPlayed => index.rem_euclid(len),
            Pattern::Down => len - 1 - index.rem_euclid(len),
            Pattern::UpDown => {
                let cycle = (2 * len - 2).max(1);
                let step = index.rem_euclid(cycle);
                if step < len { step } else { cycle - step }
            }
            Pattern::Random => (mixed(self.seed, index) % len as u64) as i64,
        };
        chosen.extend(self.pass.get(place as usize).copied());
    }
}

/// The `index`-th number of the SplitMix64 sequence of `seed`.
fn mixed(seed: u64, index: i64) -> u64 {
    let mut z = seed.wrapping_add(
        (index as u64)
            .wrapping_add(1)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15),
    );
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}
