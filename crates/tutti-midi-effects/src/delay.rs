//! [`MidiDelay`].

use alloc::vec::Vec;
use core::ops::Range;

use tutti_midi1::system;
use tutti_timeline::{Playback, Transport};
use tutti_ump::{Address, Message, Ump};
use tutti_units::{BeatDuration, Frame, Gain, Normalized, SampleRate, Seconds};

use crate::delay_clock::{DelayClock, Due, one_frame, tolerance};
use crate::ledger::{Counts, NoteLedger, Unmoved, ends_all_notes};
use crate::schedule::Scheduler;
use crate::velocity::VelocityLaw;

/// The most echoes a [`MidiDelay`] gives a note.
pub const MAX_REPEATS: u8 = 16;

/// How far apart the echoes of a [`MidiDelay`] are.
///
/// A delay is driven with one kind of timing for its whole life: free or synced.
///
/// See [`MidiDelay`] for an example.
#[derive(Clone, Copy, Debug)]
pub enum DelayTiming<'a> {
    /// A time, at the rate of the frames.
    Free {
        /// The time from a note to its first echo, and from each echo to the next.
        interval: Seconds,
        /// The rate of the frames.
        sample_rate: SampleRate,
    },
    /// A length in beats, under a transport's tempo map.
    Synced {
        /// The transport in force for the frames asked about.
        transport: &'a Transport,
        /// The beats from a note to its first echo, and from each echo to the next.
        interval: BeatDuration,
    },
}

impl DelayTiming<'_> {
    /// The time of `frame` as the echoes are kept: the frame itself when free, and the beats
    /// `clock` has passed through when synced.
    fn time(&self, clock: &DelayClock, frame: Frame) -> f64 {
        match self {
            Self::Free { .. } => frame.get() as f64,
            Self::Synced { transport, .. } => clock.time(transport, frame.get()),
        }
    }

    /// The time of one frame at `frame`.
    fn one_frame(&self, frame: Frame) -> f64 {
        match self {
            Self::Free { .. } => 1.0,
            Self::Synced { transport, .. } => one_frame(transport, frame.get()),
        }
    }

    /// The time from a note at `at` to its echo `repeat`, at least a frame for each.
    fn until(&self, at: Frame, repeat: u8) -> f64 {
        match *self {
            Self::Free {
                interval,
                sample_rate,
            } => {
                let frames = interval.get() * sample_rate.get() * f64::from(repeat) + 0.5;
                // The cast saturates, and takes a NaN to 0.
                (frames as u64).max(u64::from(repeat)) as f64
            }
            // `max` takes the other figure for a NaN.
            Self::Synced { interval, .. } => {
                (interval.get() * f64::from(repeat)).max(self.one_frame(at) * f64::from(repeat))
            }
        }
    }

    /// Whether the transport plays, or `None` with no transport.
    fn playing(&self) -> Option<bool> {
        match self {
            Self::Free { .. } => None,
            Self::Synced { transport, .. } => {
                Some(matches!(transport.playback(), Playback::Playing { .. }))
            }
        }
    }
}

/// The settings of a [`MidiDelay`].
///
/// # Examples
///
/// ```
/// use tutti_midi_effects::{DelaySettings, MidiDelay};
/// use tutti_units::Normalized;
///
/// let mut delay = MidiDelay::new(16, 256);
/// delay.set_settings(DelaySettings { repeats: 5, decay: Normalized::clamped(0.5) });
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct DelaySettings {
    /// The echoes of each note, at most [`MAX_REPEATS`].
    pub repeats: u8,
    /// The factor from the velocity of a note to that of its first echo, and from each echo to
    /// the next.
    pub decay: Normalized,
}

impl Default for DelaySettings {
    fn default() -> Self {
        Self {
            repeats: 3,
            decay: Normalized::clamped(0.7),
        }
    }
}

/// An echo to come.
#[derive(Debug)]
struct Echo {
    address: Address,
    packet: Ump,
}

/// An input note that is down, and the echoes scheduled for it.
#[derive(Clone, Copy, Debug)]
struct Sounding {
    address: Address,
    note: u8,
    /// The time of its Note On.
    at: f64,
    /// The times of its echoes' Note Ons; the first `echoes` of them are scheduled.
    ons: [f64; MAX_REPEATS as usize],
    echoes: u8,
}

/// Plays each note again after a time, weaker each time: an echo for notes.
///
/// The input goes through as it is, at its frame. Drive it as you drive an
/// [`Arpeggiator`](crate::Arpeggiator): [`begin`](Self::begin), then
/// [`advance`](Self::advance) and [`receive`](Self::receive) for each packet, then `advance`. After
/// [`new`](Self::new) nothing allocates.
///
/// A musical delay is not processing latency.
///
/// # Echoes
///
/// An echo is scheduled when its Note On arrives, with the interval, the count and the decay of
/// that frame. A MIDI 1.0 echo never becomes velocity 0. Other messages are not echoed.
///
/// An echo's Note Off follows when the input's arrives, as long after the echo's Note On as the
/// input's was after its own, so every echo has the note's length. Echoes of one key that overlap
/// end together, with one Note Off for each ([`NoteLedger`]'s rule).
///
/// The queue has a fixed capacity. An echo is taken only with room for its Note Off too, and a
/// refused one is counted.
///
/// # Free and synced
///
/// A free delay keeps each echo at its frame.
///
/// A synced delay keeps each echo as the beats still to pass until it sounds. The tempo map turns
/// them into frames as they pass. So a change of tempo, on the map or published, moves every echo
/// to come, and its Note Off with it.
///
/// Those beats are not the song position, so a seek or a loop wrap moves nothing, and each echo
/// still gets its Note Off. While the position does not move (the transport stopped, or before the
/// frame playback counts from), they pass at the tempo of that position: a note played while
/// stopped is echoed at it. A seek or a wrap between two tempos takes the one of the frame before
/// it for that one frame.
///
/// # What ends echoes
///
/// All Notes Off, All Sound Off and System Reset drop the echoes to come for their channel or
/// Group, and end the sounding ones. A stop of the transport does so for all.
///
/// # Examples
///
/// Three echoes of a short note, 10 ms (480 frames at 48 kHz) apart:
///
/// ```
/// use tutti_midi_effects::{DelayTiming, MidiDelay};
/// use tutti_units::{Frame, SampleRate, Seconds};
/// # use tutti_ump::Ump;
/// # // A MIDI 1.0 Note On and Note Off of channel 1.
/// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
/// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
///
/// let timing = DelayTiming::Free {
///     interval: Seconds::new(0.01),
///     sample_rate: SampleRate::HZ_48000,
/// };
/// let mut delay = MidiDelay::new(16, 256);
/// let mut starts = Vec::new();
/// let mut emit = |at: Frame, packet: Ump| {
///     if packet.words()[0] >> 20 & 0xF == 9 {
///         starts.push(at.get()); // a Note On
///     }
///     true
/// };
/// let span = Frame::ZERO..Frame::new(2_000);
/// delay.begin(span.clone(), timing, &mut emit);
/// delay.receive(Frame::ZERO, on(60), timing, &mut emit);
/// delay.advance(Frame::new(240), timing, &mut emit);
/// delay.receive(Frame::new(240), off(60), timing, &mut emit);
/// delay.advance(span.end, timing, &mut emit);
/// assert_eq!(starts, [0, 480, 960, 1_440]);
/// assert!(delay.is_idle());
/// ```
#[derive(Debug)]
pub struct MidiDelay {
    through: NoteLedger,
    echoes: NoteLedger,
    /// By the time each is due.
    queue: Scheduler<Echo, Due>,
    clock: DelayClock,
    /// Never longer than `notes`.
    sounding: Vec<Sounding>,
    notes: usize,
    /// The Note Offs that echoes taken still need room for.
    reserved: usize,
    settings: DelaySettings,
    was_playing: bool,
    refused: u64,
}

impl MidiDelay {
    /// The most messages one packet read brings out, at once or later: itself and its echoes.
    pub const MAX_OUTPUT_PER_INPUT: u32 = 1 + MAX_REPEATS as u32;

    /// Returns a delay that keeps `notes` input notes at once and `capacity` events of echoes to
    /// come.
    ///
    /// Each echo takes two events: its Note On and its Note Off.
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::MidiDelay;
    ///
    /// let delay = MidiDelay::new(16, 256);
    /// assert!(delay.is_idle());
    /// assert_eq!(delay.counts(), Default::default());
    /// ```
    #[must_use]
    pub fn new(notes: usize, capacity: usize) -> Self {
        Self {
            through: NoteLedger::new(notes),
            echoes: NoteLedger::new(capacity),
            queue: Scheduler::new(capacity),
            clock: DelayClock::default(),
            sounding: Vec::with_capacity(notes),
            notes,
            reserved: 0,
            settings: DelaySettings::default(),
            was_playing: false,
            refused: 0,
        }
    }

    /// Sets the settings of the notes that arrive from now on.
    ///
    /// See [`DelaySettings`] for an example.
    pub fn set_settings(&mut self, settings: DelaySettings) {
        self.settings = settings;
    }

    /// Starts the frames of `span`: a transport that stopped since the last one ends the echoes.
    ///
    /// See [`MidiDelay`] for an example.
    pub fn begin(
        &mut self,
        span: Range<Frame>,
        timing: DelayTiming<'_>,
        mut emit: impl FnMut(Frame, Ump) -> bool,
    ) {
        if let DelayTiming::Synced { transport, .. } = timing {
            self.clock.begin(transport, span.clone());
        }
        let start = span.start;
        self.through.flush(|packet| emit(start, packet));
        self.echoes.flush(|packet| emit(start, packet));
        let playing = timing.playing().unwrap_or(false);
        if self.was_playing && !playing {
            self.queue.clear();
            self.sounding.clear();
            self.reserved = 0;
            self.echoes.release_all(|packet| emit(start, packet));
        }
        self.was_playing = playing;
    }

    /// Sends the echoes due before the frame `to`.
    ///
    /// See [`MidiDelay`] for an example.
    pub fn advance(
        &mut self,
        to: Frame,
        timing: DelayTiming<'_>,
        mut emit: impl FnMut(Frame, Ump) -> bool,
    ) {
        let DelayTiming::Synced { transport, .. } = timing else {
            while let Some((due, echo)) = self.queue.pop_before(Due(to.get() as f64)) {
                // The time of a free echo is its frame.
                self.sound(Frame::new(due.0 as u64), echo, &mut emit);
            }
            return;
        };
        let to = to.get();
        while let Some(jump) = self.clock.jump_before(to) {
            self.advance_stretch(transport, jump, &mut emit);
            self.clock.take_jump(transport);
        }
        self.advance_stretch(transport, to, &mut emit);
        self.clock.move_to(transport, to);
    }

    /// Sends the echoes of a synced delay due before `end`, with no jump of `transport` between
    /// the clock's frame and it.
    fn advance_stretch(
        &mut self,
        transport: &Transport,
        end: u64,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        // What is due on the clock's own frame goes out with the frames after it.
        if end <= self.clock.frame() {
            return;
        }
        let last = end - 1;
        let reach = self.clock.time(transport, last) + tolerance(one_frame(transport, last));
        while let Some((due, echo)) = self.queue.pop_before(Due(reach)) {
            let at = self.clock.frame_of(transport, due.0, last);
            self.sound(Frame::new(at), echo, emit);
        }
    }

    fn sound(&mut self, at: Frame, echo: Echo, emit: &mut dyn FnMut(Frame, Ump) -> bool) {
        self.echoes
            .receive(echo.packet, &Unmoved, |packet| emit(at, packet));
    }

    /// Reads the packet at frame `at`.
    ///
    /// See [`MidiDelay`] for an example.
    pub fn receive(
        &mut self,
        at: Frame,
        packet: Ump,
        timing: DelayTiming<'_>,
        mut emit: impl FnMut(Frame, Ump) -> bool,
    ) {
        if let DelayTiming::Synced { transport, .. } = timing {
            while self.clock.jump_before(at.get().saturating_add(1)).is_some() {
                self.clock.take_jump(transport);
            }
        }
        self.through
            .receive(packet, &Unmoved, |packet| emit(at, packet));
        let Ok(message) = packet.decode() else {
            return;
        };
        if let Some((address, note)) = message.ended_note() {
            return self.note_off(at, address, note.get(), packet, timing);
        }
        if let Some((address, note)) = message.started_note() {
            return self.note_on(at, address, note.get(), packet, timing);
        }
        match message {
            Message::Midi1ChannelVoice(address, _) | Message::Midi2ChannelVoice(address, _)
                if ends_all_notes(&message) =>
            {
                self.cancel(at, packet, |of| of == address, &mut emit);
            }
            Message::System(group, system::Message::RealTime(system::RealTime::Reset)) => {
                self.cancel(at, packet, |of| of.group == group, &mut emit);
            }
            _ => {}
        }
    }

    /// Returns whether no echo is to come or sounding and no Note Off is still to be sent.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.queue.is_empty()
            && self.reserved == 0
            && self.through.pending_offs() == 0
            && self.echoes.pending_offs() == 0
    }

    /// Gives `emit` what ends every note sounding, those made and those passed through.
    ///
    /// The delay does not change (see [`NoteLedger::releases`](crate::NoteLedger::releases)). An
    /// echo still to come was not sent and has none.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::MidiDelay;
    ///
    /// let mut ends = 0;
    /// MidiDelay::new(16, 256).releases(|_| {
    ///     ends += 1;
    ///     true
    /// });
    /// assert_eq!(ends, 0); // nothing sounds
    /// ```
    pub fn releases(&self, mut emit: impl FnMut(Ump) -> bool) {
        // The echoes have no pedal: what goes through does, and its lifts come last.
        self.echoes.releases(&mut emit);
        self.through.releases(emit);
    }

    /// Returns the room an output needs for a window beside what the window's own packets bring
    /// out ([`MAX_OUTPUT_PER_INPUT`](Self::MAX_OUTPUT_PER_INPUT) each).
    ///
    /// That is the echoes waiting from before, the sounding echoes one All Notes Off ends, and
    /// the Note Offs passing through that the output refused before.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::MidiDelay;
    ///
    /// // 16 notes passing through, 100 echoes waiting and 100 sounding.
    /// assert_eq!(MidiDelay::new(16, 100).max_output(), 216);
    /// ```
    #[must_use]
    pub fn max_output(&self) -> usize {
        self.queue
            .capacity()
            .saturating_add(self.echoes.max_output())
            .saturating_add(self.through.max_output())
    }

    /// Returns the most messages [`releases`](Self::releases) gives.
    #[must_use]
    pub fn max_releases(&self) -> usize {
        self.through.max_releases() + self.echoes.max_releases()
    }

    /// Returns what was refused, dropped or sent late so far. A refused echo is a refused note.
    #[must_use]
    pub fn counts(&self) -> Counts {
        let mut counts = self.through.counts().plus(self.echoes.counts());
        counts.refused_notes = counts.refused_notes.saturating_add(self.refused);
        counts
    }

    fn note_on(
        &mut self,
        at: Frame,
        address: Address,
        note: u8,
        packet: Ump,
        timing: DelayTiming<'_>,
    ) {
        let repeats = self.settings.repeats.min(MAX_REPEATS);
        if self.sounding.len() >= self.notes {
            self.refused = self.refused.saturating_add(u64::from(repeats));
            return;
        }
        let mut sounding = Sounding {
            address,
            note,
            at: timing.time(&self.clock, at),
            ons: [0.0; MAX_REPEATS as usize],
            echoes: 0,
        };
        let mut factor = 1.0;
        for repeat in 1..=repeats {
            // Room for this echo's Note On and Note Off beside what is taken.
            if self.queue.len() + self.reserved + 2 > self.queue.capacity() {
                self.refused = self.refused.saturating_add(u64::from(repeats - repeat + 1));
                break;
            }
            factor *= self.settings.decay.get();
            let on = sounding.at + timing.until(at, repeat);
            let echo = Echo {
                address,
                packet: VelocityLaw::Scale(Gain::new(factor)).apply(packet),
            };
            if self.queue.push(Due(on), echo).is_err() {
                break;
            }
            sounding.ons[usize::from(repeat - 1)] = on;
            sounding.echoes = repeat;
            self.reserved += 1;
        }
        self.sounding.push(sounding);
    }

    fn note_off(
        &mut self,
        at: Frame,
        address: Address,
        note: u8,
        packet: Ump,
        timing: DelayTiming<'_>,
    ) {
        let Some(index) = self
            .sounding
            .iter()
            .position(|s| s.address == address && s.note == note)
        else {
            return;
        };
        let sounding = self.sounding.remove(index);
        // At least a frame, so no echo ends before it starts.
        let gate = (timing.time(&self.clock, at) - sounding.at).max(timing.one_frame(at));
        for &on in &sounding.ons[..usize::from(sounding.echoes)] {
            self.reserved -= 1;
            let echo = Echo { address, packet };
            // The room was reserved with the Note On.
            let pushed = self.queue.push(Due(on + gate), echo);
            debug_assert!(pushed.is_ok(), "a Note Off had no room");
        }
    }

    /// Drops what is to come for the addresses `of` names, and ends what sounds for them.
    fn cancel(
        &mut self,
        at: Frame,
        packet: Ump,
        of: impl Fn(Address) -> bool,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        self.queue.retain(|echo| !of(echo.address));
        let reserved = &mut self.reserved;
        self.sounding.retain(|sounding| {
            let gone = of(sounding.address);
            if gone {
                *reserved -= usize::from(sounding.echoes);
            }
            !gone
        });
        // The message itself has gone through.
        self.echoes
            .receive(packet, &Unmoved, |sent| sent == packet || emit(at, sent));
    }
}
