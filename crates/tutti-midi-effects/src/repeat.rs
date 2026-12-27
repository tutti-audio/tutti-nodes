//! [`NoteRepeat`].

use alloc::vec::Vec;
use core::ops::Range;

use tutti_ump::{Group, Ump};
use tutti_units::{Frame, Normalized, Samples};

use crate::keys::Strike;
use crate::step::StepTiming;
use crate::stepper::{Choose, Stepper};
use tutti_ump::sender::Counts;

/// The settings of a [`NoteRepeat`].
///
/// See [`NoteRepeat`] for an example.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct RepeatSettings {
    /// The length of each note as a fraction of its step, at least one frame.
    pub gate: Normalized,
}

impl Default for RepeatSettings {
    fn default() -> Self {
        Self {
            gate: Normalized::clamped(0.5),
        }
    }
}

/// Strikes every key of one Group that is down again at each step, as a drum machine does.
///
/// The set of keys, the steps, the gate, the jumps and stops of the transport, and what goes
/// through are those of [`Arpeggiator`](crate::Arpeggiator), without a latch. It is driven the same
/// way, and allocates nothing after [`new`](Self::new).
///
/// Free, the first step is at the frame of the first key. A key added later sounds from the next
/// step on.
///
/// # Examples
///
/// One key, 8 strikes a second, each note a quarter of a step long:
///
/// ```
/// use tutti_midi_effects::{NoteRepeat, RepeatSettings, StepTiming};
/// use tutti_ump::Group;
/// use tutti_units::{Frame, Hz, Normalized, SampleRate};
/// # use tutti_ump::Ump;
/// # // A MIDI 1.0 Note On and Note Off of channel 1.
/// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
/// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
///
/// let timing = StepTiming::Free { rate: Hz::new(8.0), sample_rate: SampleRate::HZ_48000 };
/// let mut repeat = NoteRepeat::new(Group::MIN, 16);
/// repeat.set_settings(RepeatSettings { gate: Normalized::clamped(0.25) });
/// let mut frames = Vec::new();
/// let mut emit = |at: Frame, _: Ump| {
///     frames.push(at.get());
///     true
/// };
/// let span = Frame::ZERO..Frame::new(12_000);
/// repeat.begin(span.clone(), timing, &mut emit);
/// repeat.receive(Frame::ZERO, on(36), &mut emit);
/// repeat.advance(span.end, timing, &mut emit);
/// assert_eq!(frames, [0, 1_500, 6_000, 7_500]); // on, off, on, off
/// ```
#[derive(Debug)]
pub struct NoteRepeat {
    stepper: Stepper,
    gate: Normalized,
}

/// Every note of the set.
struct All;

impl Choose for All {
    fn choose(&mut self, notes: &[Strike], _index: i64, chosen: &mut Vec<Strike>) {
        chosen.extend_from_slice(notes);
    }
}

impl NoteRepeat {
    /// Returns a repeat of the keys of `group` that keeps `capacity` of them, with the default
    /// settings.
    ///
    /// Past the capacity the oldest key is dropped and counted.
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::{NoteRepeat, StepTiming};
    /// use tutti_ump::Group;
    /// use tutti_units::{Hz, SampleRate};
    ///
    /// let timing = StepTiming::Free { rate: Hz::new(8.0), sample_rate: SampleRate::HZ_48000 };
    /// let repeat = NoteRepeat::new(Group::MIN, 16);
    /// assert!(repeat.is_idle(timing));
    /// ```
    #[must_use]
    pub fn new(group: Group, capacity: usize) -> Self {
        Self {
            stepper: Stepper::new(group, capacity),
            gate: RepeatSettings::default().gate,
        }
    }

    /// Sets the settings of the steps from now on.
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::{NoteRepeat, RepeatSettings};
    /// use tutti_ump::Group;
    /// use tutti_units::Normalized;
    ///
    /// let mut repeat = NoteRepeat::new(Group::MIN, 16);
    /// repeat.set_settings(RepeatSettings { gate: Normalized::clamped(0.9) });
    /// ```
    pub fn set_settings(&mut self, settings: RepeatSettings) {
        self.gate = settings.gate;
    }

    /// Starts the frames of `span`: reads the transport's jumps and whether it plays.
    ///
    /// See [`NoteRepeat`] for an example.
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
    /// See [`NoteRepeat`] for an example.
    pub fn advance(
        &mut self,
        to: Frame,
        timing: StepTiming<'_>,
        mut emit: impl FnMut(Frame, Ump) -> bool,
    ) {
        self.stepper
            .advance(to, timing, self.gate, &mut All, &mut emit);
    }

    /// Reads the packet at frame `at`.
    ///
    /// See [`NoteRepeat`] for an example.
    pub fn receive(&mut self, at: Frame, packet: Ump, mut emit: impl FnMut(Frame, Ump) -> bool) {
        self.stepper.receive(at, packet, &mut emit);
    }

    /// Returns whether nothing sounds or is to come until a key or the transport changes.
    ///
    /// See [`Arpeggiator::is_idle`](crate::Arpeggiator::is_idle) for an example.
    #[must_use]
    pub fn is_idle(&self, timing: StepTiming<'_>) -> bool {
        self.stepper.is_idle(timing)
    }

    /// Gives `emit` what ends every note sounding, those made and those passed through.
    ///
    /// The repeat does not change (see [`Relay::for_each_release`](tutti_ump::sender::Relay::for_each_release)).
    ///
    /// See [`Arpeggiator::for_each_release`](crate::Arpeggiator::for_each_release) for an example.
    pub fn for_each_release(&self, mut emit: impl FnMut(Ump) -> bool) {
        self.stepper.for_each_release(&mut emit);
    }

    /// Returns the room an output needs beside one message for each packet read, over a window
    /// of `frames`: a Note On and a Note Off for each key at each step the window can hold, and
    /// the Note Offs of the notes that sound or pass through.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::NoteRepeat;
    /// use tutti_ump::Group;
    /// use tutti_units::Samples;
    ///
    /// // At most 102 steps in 6 400 frames, 8 keys, and 128 notes passing through.
    /// let repeat = NoteRepeat::new(Group::MIN, 8);
    /// assert_eq!(repeat.max_output(Samples::new(6_400)), 2 * 8 * 102 + 8 + 128);
    /// ```
    #[must_use]
    pub fn max_output(&self, frames: Samples) -> usize {
        self.stepper.max_output(frames, self.stepper.max_keys())
    }

    /// Returns the most messages [`for_each_release`](Self::for_each_release) gives.
    #[must_use]
    pub fn max_releases(&self) -> usize {
        self.stepper.max_releases()
    }

    /// Returns what was refused, dropped or sent late so far.
    #[must_use]
    pub fn counts(&self) -> Counts {
        self.stepper.counts()
    }
}
