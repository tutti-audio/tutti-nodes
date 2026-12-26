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

/// Sends what it is given, and each note again at an interval, weaker each time.
///
/// - **The input goes through** as it is, at its frame.
/// - **A free delay** keeps each echo at its frame.
/// - **A synced delay** keeps each echo as the beats still to pass until it sounds, and the tempo
///   map turns them into frames as they pass: a change of tempo, on the map or published, moves
///   every echo to come, and its Note Off with it. The beats passed are not the song position, so
///   a seek or a loop wrap moves nothing and each echo still gets its Note Off. While the
///   position does not move (the transport stopped, or before the frame playback counts from)
///   they pass at the tempo of that position: a note played while stopped is echoed at it. A
///   seek or wrap between two tempos takes the one of the frame before it for that one frame.
/// - **An echo** of a Note On is scheduled when it arrives, with the interval, the count and the
///   decay of that frame (in seconds or in beats); a MIDI 1.0 echo never becomes velocity 0. Its Note Off follows when
///   the input's arrives, as long after the echo's Note On as the input's was after its own, so
///   every echo has the note's gate. Other messages are not echoed.
/// - **Echoes of one key that overlap** end together, with one Note Off for each
///   ([`NoteLedger`]'s rule).
/// - **The queue has a fixed capacity.** An echo is taken only with room for its Note Off too;
///   one refused is counted.
/// - **All Notes Off, All Sound Off and System Reset** drop the echoes to come for their channel
///   or Group and end the sounding ones. **A stop** of the transport does so for all.
///
/// It is driven as [`Arpeggiator`](crate::Arpeggiator) is, with one kind of timing for its life:
/// free or synced. A musical delay is not latency. After [`new`](Self::new) nothing allocates.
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
    /// A delay that keeps `notes` input notes at once and `capacity` events of echoes to come,
    /// two for each echo.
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
    pub fn set_settings(&mut self, settings: DelaySettings) {
        self.settings = settings;
    }

    /// Starts the frames of `span`: a transport that stopped since the last one ends the echoes.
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

    /// Whether no echo is to come or sounding and no Note Off is still to be sent.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.queue.is_empty()
            && self.reserved == 0
            && self.through.pending_offs() == 0
            && self.echoes.pending_offs() == 0
    }

    /// Gives `emit` what ends every note sounding, those made and those passed through, and
    /// changes nothing: see [`NoteLedger::releases`](crate::NoteLedger::releases). An echo still
    /// to come was not sent and has none.
    pub fn releases(&self, mut emit: impl FnMut(Ump) -> bool) {
        // The echoes have no pedal: what goes through does, and its lifts come last.
        self.echoes.releases(&mut emit);
        self.through.releases(emit);
    }

    /// The most messages [`releases`](Self::releases) gives.
    #[must_use]
    pub fn max_releases(&self) -> usize {
        self.through.max_releases() + self.echoes.max_releases()
    }

    /// What was refused, dropped or sent late so far. A refused echo is a refused note.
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
