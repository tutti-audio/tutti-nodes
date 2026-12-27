//! [`Arpeggiator`].

use alloc::vec::Vec;
use core::ops::Range;

use tutti_ump::{Group, Ump};
use tutti_units::{Frame, Normalized, Samples};

use crate::keys::Strike;
use crate::step::StepTiming;
use crate::stepper::{Choose, Stepper};
use tutti_ump::sender::Counts;

/// The most octaves an [`Arpeggiator`] plays over.
pub const MAX_OCTAVES: u8 = 8;

/// The order an [`Arpeggiator`] plays the keys in.
///
/// Over more than one octave the keys are played octave by octave: all of them, then all of them
/// twelve semitones up, and so on.
///
/// See [`ArpSettings`] for an example.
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
///
/// # Examples
///
/// ```
/// use tutti_midi_effects::{ArpSettings, Arpeggiator, Pattern};
/// use tutti_ump::Group;
///
/// let settings = ArpSettings { pattern: Pattern::UpDown, octaves: 2, ..ArpSettings::default() };
/// let mut arp = Arpeggiator::new(Group::MIN, 16, 1);
/// arp.set_settings(settings);
/// ```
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

/// Plays the keys of one Group that are down one after another: hold a chord and hear it broken up.
///
/// Each key is a *step* of a [`StepClock`](crate::StepClock): at a rate of your choosing, or on the
/// beats of a transport. Each note has the channel, velocity, attribute and protocol of its key,
/// and exactly one Note Off. An octave moves an Attribute Pitch 7.9 with the note number; a note
/// whose number would pass 127, or whose pitch would leave its range, is left out of that octave.
/// Every other message of the Group, and every other Group, goes through.
///
/// # Driving it
///
/// Audio is made in *spans* of frames (sample times). For each span call [`begin`](Self::begin).
/// Then, for each input packet in order, call [`advance`](Self::advance) to its frame and
/// [`receive`](Self::receive). Then call `advance` to the end of the span.
///
/// Each call takes `emit`, which returns whether it took the packet. Its frames never go backwards.
/// After [`new`](Self::new) nothing allocates.
///
/// # Which keys play
///
/// The *set* is the keys down, and those the Damper or Sostenuto pedal keeps. The pedals are read
/// and not sent on. All Notes Off and the mode messages release the keys, so those a pedal keeps
/// stay until it comes up. All Sound Off empties the set and leaves the pedals where they are;
/// System Reset empties it and lifts them. Each of these empties the latched chord and ends the
/// sounding note.
///
/// With the latch on, a chord stays when its keys are up. A key struck when none is down starts a
/// new chord.
///
/// # Timing
///
/// Free, the first step is at the frame of the first key, and the sequence starts again with each
/// new set. Synced, step `k` of the pattern is on grid line `k`, so after a seek or a loop wrap it
/// goes on from the new position. The sounding note ends at a jump, and at a stop.
///
/// # Examples
///
/// Two keys at 8 steps a second, each note half a step long:
///
/// ```
/// use tutti_midi_effects::{Arpeggiator, StepTiming};
/// use tutti_ump::Group;
/// use tutti_units::{Frame, Hz, SampleRate};
/// # use tutti_ump::Ump;
/// # // A MIDI 1.0 Note On and Note Off of channel 1.
/// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
/// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
///
/// let timing = StepTiming::Free { rate: Hz::new(8.0), sample_rate: SampleRate::HZ_48000 };
/// let mut arp = Arpeggiator::new(Group::MIN, 16, 1);
/// let mut out = Vec::new();
/// let mut emit = |at: Frame, packet: Ump| {
///     out.push((at.get(), packet.words()[0] >> 8 & 0x7F));
///     true
/// };
/// let span = Frame::ZERO..Frame::new(12_000);
/// arp.begin(span.clone(), timing, &mut emit);
/// arp.receive(Frame::ZERO, on(60), &mut emit);
/// arp.receive(Frame::ZERO, on(64), &mut emit);
/// arp.advance(span.end, timing, &mut emit);
/// // (frame, key): each key's Note On, then its Note Off.
/// assert_eq!(out, [(0, 60), (3_000, 60), (6_000, 64), (9_000, 64)]);
/// ```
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
    /// The notes of one octave of the pass. Room for every key.
    pass: Vec<Strike>,
}

impl Arpeggiator {
    /// Returns an arpeggiator of the keys of `group` that keeps `capacity` of them.
    ///
    /// It has the default settings, and `seed` fixes the sequence of [`Pattern::Random`]. Past the
    /// capacity the oldest key is dropped and counted.
    ///
    /// See [`Arpeggiator`] for an example.
    #[must_use]
    pub fn new(group: Group, capacity: usize, seed: u64) -> Self {
        let settings = ArpSettings::default();
        Self {
            stepper: Stepper::new(group, capacity),
            order: Order {
                pattern: settings.pattern,
                octaves: settings.octaves,
                seed,
                pass: Vec::with_capacity(capacity.max(1)),
            },
            gate: settings.gate,
        }
    }

    /// Sets the settings of the steps from now on.
    ///
    /// See [`ArpSettings`] for an example.
    pub fn set_settings(&mut self, settings: ArpSettings) {
        self.order.pattern = settings.pattern;
        self.order.octaves = settings.octaves.clamp(1, MAX_OCTAVES);
        self.gate = settings.gate;
        self.stepper.set_latch(settings.latch);
    }

    /// Starts the frames of `span`: reads the transport's jumps and whether it plays.
    ///
    /// See [`Arpeggiator`] for an example.
    pub fn begin(
        &mut self,
        span: Range<Frame>,
        timing: StepTiming<'_>,
        mut emit: impl FnMut(Frame, Ump) -> bool,
    ) {
        self.stepper.begin(span, timing, &mut emit);
    }

    /// Plays what falls before the frame `to`.
    ///
    /// See [`Arpeggiator`] for an example.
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
    ///
    /// See [`Arpeggiator`] for an example.
    pub fn receive(&mut self, at: Frame, packet: Ump, mut emit: impl FnMut(Frame, Ump) -> bool) {
        self.stepper.receive(at, packet, &mut emit);
    }

    /// Returns whether nothing sounds or is to come until a key or the transport changes.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::{Arpeggiator, StepTiming};
    /// use tutti_ump::Group;
    /// use tutti_units::{Hz, SampleRate};
    ///
    /// let timing = StepTiming::Free { rate: Hz::new(8.0), sample_rate: SampleRate::HZ_48000 };
    /// assert!(Arpeggiator::new(Group::MIN, 16, 1).is_idle(timing)); // no key is down
    /// ```
    #[must_use]
    pub fn is_idle(&self, timing: StepTiming<'_>) -> bool {
        self.stepper.is_idle(timing)
    }

    /// Gives `emit` what ends every note sounding, those made and those passed through.
    ///
    /// The arpeggiator does not change (see
    /// [`Relay::for_each_release`](tutti_ump::sender::Relay::for_each_release)).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::Arpeggiator;
    /// use tutti_ump::Group;
    ///
    /// let mut ends = 0;
    /// Arpeggiator::new(Group::MIN, 16, 1).for_each_release(|_| {
    ///     ends += 1;
    ///     true
    /// });
    /// assert_eq!(ends, 0); // nothing sounds
    /// ```
    pub fn for_each_release(&self, mut emit: impl FnMut(Ump) -> bool) {
        self.stepper.for_each_release(&mut emit);
    }

    /// Returns the room an output needs beside one message for each packet read, over a window
    /// of `frames`: a Note On and a Note Off for each step the window can hold, one note a step,
    /// and the Note Offs of the notes that sound or pass through.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::Arpeggiator;
    /// use tutti_ump::Group;
    /// use tutti_units::Samples;
    ///
    /// // At most 102 steps in 6 400 frames, 8 keys, and 128 notes passing through.
    /// let arpeggiator = Arpeggiator::new(Group::MIN, 8, 0);
    /// assert_eq!(arpeggiator.max_output(Samples::new(6_400)), 2 * 102 + 8 + 128);
    /// ```
    #[must_use]
    pub fn max_output(&self, frames: Samples) -> usize {
        self.stepper.max_output(frames, 1)
    }

    /// Returns the most messages [`for_each_release`](Self::for_each_release) gives.
    #[must_use]
    pub fn max_releases(&self) -> usize {
        self.stepper.max_releases()
    }

    /// Returns what was refused, dropped or sent late so far.
    ///
    /// # Examples
    ///
    /// A second key in an arpeggiator of one key drops the first:
    ///
    /// ```
    /// use tutti_midi_effects::Arpeggiator;
    /// use tutti_ump::Group;
    /// use tutti_units::Frame;
    /// # use tutti_ump::Ump;
    /// # // A MIDI 1.0 Note On and Note Off of channel 1.
    /// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
    /// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
    ///
    /// let mut arp = Arpeggiator::new(Group::MIN, 1, 1);
    /// arp.receive(Frame::ZERO, on(60), |_, _| true);
    /// arp.receive(Frame::ZERO, on(64), |_, _| true);
    /// assert_ne!(arp.counts(), Default::default());
    /// ```
    #[must_use]
    pub fn counts(&self) -> Counts {
        self.stepper.counts()
    }
}

impl Choose for Order {
    fn choose(&mut self, notes: &[Strike], index: i64, chosen: &mut Vec<Strike>) {
        // A pass up is the keys of each octave in turn; only the octave of the step is put in
        // order.
        let octave_of = |octave: u8| {
            notes
                .iter()
                .filter_map(move |note| note.raised(12 * octave))
        };
        let mut lens = [0; MAX_OCTAVES as usize];
        for (octave, len) in (0..self.octaves).zip(&mut lens) {
            *len = octave_of(octave).count() as i64;
        }
        let len: i64 = lens.iter().sum();
        if len == 0 {
            return;
        }
        let mut place = match self.pattern {
            Pattern::Up | Pattern::AsPlayed => index.rem_euclid(len),
            Pattern::Down => len - 1 - index.rem_euclid(len),
            Pattern::UpDown => {
                let cycle = (2 * len - 2).max(1);
                let step = index.rem_euclid(cycle);
                if step < len { step } else { cycle - step }
            }
            Pattern::Random => (mixed(self.seed, index) % len as u64) as i64,
        };
        for (octave, len) in (0..self.octaves).zip(lens) {
            if place < len {
                self.pass.clear();
                self.pass.extend(octave_of(octave));
                if self.pattern != Pattern::AsPlayed {
                    self.pass
                        .sort_unstable_by_key(|note| (note.key.get(), note.channel.get()));
                }
                chosen.extend(self.pass.get(place as usize).copied());
                return;
            }
            place -= len;
        }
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
