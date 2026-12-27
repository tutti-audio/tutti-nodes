//! What an arpeggiator and a note repeat share: the keys, the step clock, and the notes a
//! step sounds until its gate ends.

use alloc::vec::Vec;
use core::ops::Range;

use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::{channel_voice, system};
use tutti_timeline::{Run, RunCursor, Runs};
use tutti_ump::midi2::ChannelVoice;
use tutti_ump::{Address, Group, Message, Ump};
use tutti_units::{Frame, Losses, Normalized, Samples};

use crate::keys::{Keys, NoteOn, Strike};
use crate::step::{MIN_STEP, StepClock, StepTiming};
use tutti_ump::sender::{Counts, Relay};

/// The notes passing through that are kept at once, those of other Groups.
const THROUGH: usize = 128;

/// Which notes of the set a step sounds.
pub(crate) trait Choose {
    /// Puts in `chosen`, empty here, the notes of the step `index`. `notes` holds the distinct
    /// keys, the first struck first, and `chosen` has room for as many.
    fn choose(&mut self, notes: &[Strike], index: i64, chosen: &mut Vec<Strike>);
}

/// The frame of the first of `runs` that starts with a jump.
pub(crate) fn first_jump(mut runs: Runs<'_>) -> Option<u64> {
    runs.find(Run::jumped).map(|run| run.frames().start.get())
}

#[derive(Debug)]
pub(crate) struct Stepper {
    group: Group,
    keys: Keys,
    /// What comes through as it is.
    through: Relay,
    /// The notes the steps sound.
    made: Relay,
    clock: StepClock,
    /// The frame the sounding notes end at.
    gate_end: Option<u64>,
    /// The frames before it are done.
    cursor: u64,
    /// Where the transport jumps, span after span.
    jumps: RunCursor,
    /// The next jump ahead in the span, and the frame the span ends before.
    next_jump: Option<u64>,
    end: u64,
    notes: Vec<Strike>,
    chosen: Vec<Strike>,
}

impl Stepper {
    pub(crate) fn new(group: Group, capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            group,
            keys: Keys::new(capacity),
            through: Relay::new(THROUGH),
            made: Relay::new(capacity),
            clock: StepClock::new(),
            gate_end: None,
            cursor: 0,
            jumps: RunCursor::default(),
            next_jump: None,
            end: 0,
            notes: Vec::with_capacity(capacity),
            chosen: Vec::with_capacity(capacity),
        }
    }

    pub(crate) fn set_latch(&mut self, on: bool) {
        self.keys.set_latch(on);
        if self.keys.active().is_empty() {
            self.clock.restart(None);
        }
    }

    pub(crate) fn begin(
        &mut self,
        span: Range<Frame>,
        timing: StepTiming<'_>,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        let start = span.start;
        self.cursor = start.get();
        self.through.flush(|packet| emit(start, packet));
        self.made.flush(|packet| emit(start, packet));
        self.next_jump = None;
        self.end = span.end.get();
        if let StepTiming::Synced { transport, .. } = timing {
            if !timing.is_running() {
                self.end_step(start.get(), emit);
            }
            self.next_jump = first_jump(self.jumps.runs(transport, span));
        }
    }

    /// Does what falls before `to`: the jumps, the ends of gates and the steps.
    pub(crate) fn advance(
        &mut self,
        to: Frame,
        timing: StepTiming<'_>,
        gate: Normalized,
        choose: &mut dyn Choose,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        let to = to.get();
        loop {
            let jump = self.next_jump.filter(|&at| at < to);
            let off = self
                .gate_end
                .map(|at| at.max(self.cursor))
                .filter(|&at| at < to);
            let boundary = jump.unwrap_or(to).min(off.unwrap_or(to)).max(self.cursor);
            if !self.keys.active().is_empty()
                && let Some(step) = self
                    .clock
                    .next_step(timing, Frame::new(self.cursor)..Frame::new(boundary))
            {
                self.cursor = step.at.get();
                self.end_step(self.cursor, emit);
                self.sound(step.at, step.index, choose, emit);
                let frames = (step.length as f64 * gate.get() + 0.5) as u64;
                self.gate_end = Some(self.cursor.saturating_add(frames.max(1)));
                continue;
            }
            if let Some(at) = jump.filter(|&at| at <= boundary) {
                self.cursor = at.max(self.cursor);
                self.end_step(self.cursor, emit);
                self.clock.jumped();
                // A cursor that has read nothing flags no first frame: the jumps after `at`.
                self.next_jump = match timing {
                    StepTiming::Synced { transport, .. } => {
                        let ahead = Frame::new(at)..Frame::new(self.end);
                        first_jump(RunCursor::default().runs(transport, ahead))
                    }
                    StepTiming::Free { .. } => None,
                };
            } else if let Some(at) = off {
                self.cursor = at;
                self.end_step(at, emit);
            } else {
                break;
            }
        }
        self.cursor = self.cursor.max(to);
    }

    pub(crate) fn receive(
        &mut self,
        at: Frame,
        packet: Ump,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        let mut through = |packet| emit(at, packet);
        let Ok(message) = packet.decode() else {
            let _ = self.through.send(packet, through);
            return;
        };
        match message {
            Message::Midi1ChannelVoice(address, _) | Message::Midi2ChannelVoice(address, _)
                if address.group == self.group =>
            {
                self.channel_voice(at, address, &message, packet, emit);
            }
            Message::System(group, system::Message::RealTime(system::RealTime::Reset))
                if group == self.group =>
            {
                let _ = self.through.send(packet, &mut through);
                self.keys.clear();
                self.clock.restart(None);
                self.end_step(at.get(), emit);
            }
            _ => {
                let _ = self.through.send(packet, through);
            }
        }
    }

    pub(crate) fn is_idle(&self, timing: StepTiming<'_>) -> bool {
        self.gate_end.is_none()
            && self.through.pending() == 0
            && self.made.pending() == 0
            && (self.keys.active().is_empty() || !timing.is_running())
    }

    /// What ends everything sounding: the notes made and the notes passed through, then the pedals.
    pub(crate) fn for_each_release(&self, emit: &mut dyn FnMut(Ump) -> bool) {
        // The notes made have no pedal: what goes through does, and its lifts come last.
        self.made.for_each_release(&mut *emit);
        self.through.for_each_release(emit);
    }

    /// The most keys that are down at once.
    pub(crate) fn max_keys(&self) -> usize {
        self.made.capacity()
    }

    /// The room of an output beside one message for each packet read, over a window of `frames`
    /// whose steps sound at most `notes_per_step` notes each.
    pub(crate) fn max_output(&self, frames: Samples, notes_per_step: usize) -> usize {
        // A window of `n` frames has at most `n / MIN_STEP + 1` steps, and a step before it may
        // end inside.
        let steps = (frames.get() as u64).div_ceil(MIN_STEP).saturating_add(2);
        usize::try_from(steps)
            .unwrap_or(usize::MAX)
            .saturating_mul(2 * notes_per_step)
            .saturating_add(self.made.capacity())
            .saturating_add(self.through.capacity())
    }

    /// The most messages [`for_each_release`](Self::for_each_release) gives.
    pub(crate) fn max_releases(&self) -> usize {
        self.made.max_releases() + self.through.max_releases()
    }

    pub(crate) fn counts(&self) -> Counts {
        let mut counts = self.through.counts() + self.made.counts();
        counts.refused_notes += Losses::evicted(self.keys.evicted());
        counts
    }

    fn channel_voice(
        &mut self,
        at: Frame,
        address: Address,
        message: &Message,
        packet: Ump,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        let channel = address.channel;
        if let Some((_, key)) = message.ended_note() {
            self.keys.note_off(channel, key);
            if self.keys.active().is_empty() {
                self.clock.restart(None);
            }
            return;
        }
        if let Some((_, key)) = message.started_note() {
            let on = match *message {
                Message::Midi1ChannelVoice(_, channel_voice::Message::NoteOn { velocity, .. }) => {
                    NoteOn::Midi1(velocity)
                }
                Message::Midi2ChannelVoice(
                    _,
                    ChannelVoice::NoteOn {
                        velocity,
                        attribute,
                        ..
                    },
                ) => NoteOn::Midi2(velocity, attribute),
                _ => return,
            };
            let empty = self.keys.active().is_empty();
            if self.keys.note_on(channel, key, on) || empty {
                self.clock.restart(Some(at));
            }
            return;
        }
        let change = match *message {
            Message::Midi1ChannelVoice(
                _,
                channel_voice::Message::ControlChange { controller, value },
            ) => Some((controller, value)),
            Message::Midi2ChannelVoice(_, ChannelVoice::ControlChange { controller, value }) => {
                // The top seven bits, as MIDI 1.0 reads a pedal.
                Some((controller, value.to_u7()))
            }
            _ => None,
        };
        match change {
            // The two pedals MIDI defines to sustain keep keys in the set; Hold 2 goes through.
            Some((controller, value))
                if controller == ControllerNumber::DAMPER_PEDAL
                    || controller == ControllerNumber::SOSTENUTO =>
            {
                self.keys.pedal(channel, controller, value);
                if self.keys.active().is_empty() {
                    self.clock.restart(None);
                }
                return;
            }
            Some((controller, value)) if controller == ControllerNumber::RESET_ALL_CONTROLLERS => {
                self.keys.pedal(channel, controller, value);
            }
            _ => {}
        }
        let _ = self.through.send(packet, |packet| emit(at, packet));
        if let Some(stop) = change.and_then(|(controller, _)| controller.stop()) {
            self.keys.stop(channel, stop);
            if self.keys.active().is_empty() {
                self.clock.restart(None);
            }
            // The made notes of the channel end; the message itself has gone through.
            self.made.end_notes_for(packet, |packet| emit(at, packet));
        }
    }

    /// Ends the sounding notes.
    fn end_step(&mut self, at: u64, emit: &mut dyn FnMut(Frame, Ump) -> bool) {
        self.gate_end = None;
        self.made.end_notes(|packet| emit(Frame::new(at), packet));
    }

    fn sound(
        &mut self,
        at: Frame,
        index: i64,
        choose: &mut dyn Choose,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        self.notes.clear();
        self.notes.extend_from_slice(self.keys.active());
        // One of each key, with its first strike's place and its last strike's Note On.
        self.notes
            .sort_unstable_by_key(|note| (note.channel.get(), note.key.get(), note.id));
        self.notes.dedup_by(|later, first| {
            let same = later.channel == first.channel && later.key == first.key;
            if same {
                first.on = later.on;
            }
            same
        });
        self.notes.sort_unstable_by_key(|note| note.id);
        self.chosen.clear();
        choose.choose(&self.notes, index, &mut self.chosen);
        for note in &self.chosen {
            let address = Address {
                group: self.group,
                channel: note.channel,
            };
            let on = match note.on {
                NoteOn::Midi1(velocity) => {
                    Message::midi1(address, channel_voice::Message::note_on(note.key, velocity))
                }
                NoteOn::Midi2(velocity, attribute) => Message::midi2(
                    address,
                    ChannelVoice::NoteOn {
                        note: note.key,
                        velocity,
                        attribute,
                    },
                ),
            };
            let _ = self.made.send(Ump::from(on), |packet| emit(at, packet));
        }
    }
}
