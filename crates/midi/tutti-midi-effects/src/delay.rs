//! [`MidiDelay`].

use alloc::vec::Vec;
use core::ops::Range;

use tutti_midi1::system;
use tutti_timeline::tutti_tempo::first_frame_at_or_after;
use tutti_timeline::{Playback, Transport};
use tutti_ump::{Address, Message, Ump};
use tutti_units::{BeatDuration, Frame, Gain, Normalized, SampleRate, Seconds};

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
    /// The frames from a note at `at` to its echo `repeat`, at least one for each.
    fn frames(&self, at: Frame, repeat: u8) -> u64 {
        let frames = match *self {
            Self::Free {
                interval,
                sample_rate,
            } => interval.get() * sample_rate.get() * f64::from(repeat) + 0.5,
            Self::Synced {
                transport,
                interval,
            } => {
                let beat = transport.position_at(at).beat;
                let mut view = transport.tempo_map().view(transport.rate());
                let span = view.seconds_at(beat + interval * f64::from(repeat)).get()
                    - view.seconds_at(beat).get();
                first_frame_at_or_after(span * transport.rate().get()) as f64
            }
        };
        // The cast saturates, and takes a NaN to 0.
        (frames as u64).max(u64::from(repeat))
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
    /// The frame of its Note On.
    at: u64,
    /// The frames of its echoes' Note Ons; the first `echoes` of them are scheduled.
    ons: [u64; MAX_REPEATS as usize],
    echoes: u8,
}

/// Sends what it is given, and each note again at an interval, weaker each time.
///
/// - **The input goes through** as it is, at its frame.
/// - **An echo** of a Note On is scheduled when it arrives, with the interval, the count and the
///   decay of that frame; a MIDI 1.0 echo never becomes velocity 0. Its Note Off follows when
///   the input's arrives, as long after the echo's Note On as the input's was after its own, so
///   every echo has the note's gate. Other messages are not echoed.
/// - **Echoes of one key that overlap** end together, with one Note Off for each
///   ([`NoteLedger`]'s rule).
/// - **The queue has a fixed capacity.** An echo is taken only with room for its Note Off too;
///   one refused is counted.
/// - **All Notes Off, All Sound Off and System Reset** drop the echoes to come for their channel
///   or Group and end the sounding ones. **A stop** of the transport does so for all. A seek or
///   a loop wrap moves nothing: the echoes are in frames, and each still gets its Note Off.
///
/// It is driven as [`Arpeggiator`](crate::Arpeggiator) is. A musical delay is not latency. After
/// [`new`](Self::new) nothing allocates.
#[derive(Debug)]
pub struct MidiDelay {
    through: NoteLedger,
    echoes: NoteLedger,
    queue: Scheduler<Echo>,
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

    /// Sends the echoes due before `to`.
    pub fn advance(&mut self, to: Frame, mut emit: impl FnMut(Frame, Ump) -> bool) {
        while let Some((at, echo)) = self.queue.pop_before(to) {
            self.echoes
                .receive(echo.packet, &Unmoved, |packet| emit(at, packet));
        }
    }

    /// Reads the packet at frame `at`.
    pub fn receive(
        &mut self,
        at: Frame,
        packet: Ump,
        timing: DelayTiming<'_>,
        mut emit: impl FnMut(Frame, Ump) -> bool,
    ) {
        self.through
            .receive(packet, &Unmoved, |packet| emit(at, packet));
        let Ok(message) = packet.decode() else {
            return;
        };
        if let Some((address, note)) = message.ended_note() {
            return self.note_off(at, address, note.get(), packet);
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

    /// Gives `emit` a Note Off for each note sounding, those passed through and the echoes, and
    /// changes nothing: see [`NoteLedger::note_offs`](crate::NoteLedger::note_offs). An echo still
    /// to come was not sent and has none.
    pub fn note_offs(&self, mut emit: impl FnMut(Ump) -> bool) {
        self.through.note_offs(&mut emit);
        self.echoes.note_offs(emit);
    }

    /// The most notes [`note_offs`](Self::note_offs) gives.
    #[must_use]
    pub fn max_sounding(&self) -> usize {
        self.through.capacity() + self.echoes.capacity()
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
            at: at.get(),
            ons: [0; MAX_REPEATS as usize],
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
            let on = at.get().saturating_add(timing.frames(at, repeat));
            let echo = Echo {
                address,
                packet: VelocityLaw::Scale(Gain::new(factor)).apply(packet),
            };
            if self.queue.push(Frame::new(on), echo).is_err() {
                break;
            }
            sounding.ons[usize::from(repeat - 1)] = on;
            sounding.echoes = repeat;
            self.reserved += 1;
        }
        self.sounding.push(sounding);
    }

    fn note_off(&mut self, at: Frame, address: Address, note: u8, packet: Ump) {
        let Some(index) = self
            .sounding
            .iter()
            .position(|s| s.address == address && s.note == note)
        else {
            return;
        };
        let sounding = self.sounding.remove(index);
        let gate = at.get().saturating_sub(sounding.at).max(1);
        for &on in &sounding.ons[..usize::from(sounding.echoes)] {
            self.reserved -= 1;
            let echo = Echo { address, packet };
            // The room was reserved with the Note On.
            let pushed = self.queue.push(Frame::new(on.saturating_add(gate)), echo);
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
