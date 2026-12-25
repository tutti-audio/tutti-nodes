//! What a [`ClipPlayer`](crate::ClipPlayer) does about the controllers across a jump: what
//! returns the settings the output was given, the status the clip has by the new position, read
//! by a General MIDI 2 receiver for each Group, and the values a receiver downstream has been
//! moved to.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use tutti_general_midi::receiver::{Receiver, Touched};
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::parameter_number::Rpn;
use tutti_midi1::{MidiChannel, U7, U14, channel_voice};
use tutti_ump::midi2::{BendValue, ChannelVoice, ControlValue};
use tutti_ump::translation::Translation;
use tutti_ump::{Address, Form, Group, Message, Ump, byte_stream, soundfont_nrpn};
use tutti_universal_sysex::tuning::Capacity;
use tutti_universal_sysex::{DeviceId, universal};

use crate::clip::ClipTimeline;
use crate::index::{of_group, place};
use crate::reading::{CHANNELS, GROUPS, Reading, stores};

/// The controllers whose values are followed, each with its value in a receiver that was told
/// nothing: the pedals and switches first, then the continuous ones (General MIDI 2 section 3).
const TRACKED: [(u8, u8); 21] = [
    (64, 0),
    (65, 0),
    (66, 0),
    (67, 0),
    (68, 0),
    (69, 0),
    (1, 0),
    (7, 100),
    (10, 64),
    (11, 127),
    (5, 0),
    (71, 64),
    (72, 64),
    (73, 64),
    (74, 64),
    (75, 64),
    (76, 64),
    (77, 64),
    (78, 64),
    (91, 40),
    (93, 0),
];

/// The bits of the pedals and switches, the first six of [`TRACKED`], which are on from 64.
const SWITCHES: u32 = 0x3F;
const BEND: u32 = 1 << 21;
const PRESSURE: u32 = 1 << 22;

/// What Reset All Controllers returns (RP-015), of what is followed: the damper, Portamento,
/// Sostenuto, Soft, Modulation, Expression, the bend and the pressure.
const RESET_BY_121: u32 =
    (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3) | (1 << 6) | (1 << 9) | BEND | PRESSURE;

/// The MIDI 1.0 Pitch Bend of no bend.
const CENTER_BEND: U14 = U14::new(0x2000).unwrap();

/// The controllers that [`Moved::give_back`] leaves where they are.
#[derive(Clone, Copy)]
pub(crate) enum Keep {
    Nothing,
    /// All but the pedals and switches.
    Continuous,
}

/// The controllers a receiver has off their initial values, for each Group and Channel.
pub(crate) struct Moved {
    bits: Box<[u32]>,
}

impl Moved {
    pub(crate) fn new() -> Self {
        Self {
            bits: vec![0; GROUPS * CHANNELS].into_boxed_slice(),
        }
    }

    pub(crate) fn is_clear(&self) -> bool {
        self.bits.iter().all(|&bits| bits == 0)
    }

    /// Reads a packet that went to the receiver.
    pub(crate) fn sent(&mut self, packet: Ump) {
        let Ok(message) = packet.decode() else {
            return;
        };
        let (address, change) = match message {
            Message::Midi1ChannelVoice(address, voice) => (address, change1(voice)),
            Message::Midi2ChannelVoice(address, voice) => (address, change2(&voice)),
            _ => return,
        };
        let bits = &mut self.bits[index(address)];
        match change {
            Some(Change::Set(bit, true)) => *bits |= bit,
            Some(Change::Set(bit, false)) => *bits &= !bit,
            Some(Change::Reset) => *bits &= !RESET_BY_121,
            None => {}
        }
    }

    /// Sends what returns the moved controllers to their initial values, but those `keep`
    /// names; a pedal or a switch is lifted whatever it says. Each one `emit` takes is moved no longer. Returns how many it refused.
    pub(crate) fn give_back(
        &mut self,
        midi1: bool,
        keep: Keep,
        emit: &mut dyn FnMut(Ump) -> bool,
    ) -> u64 {
        let mut refused = 0;
        for (position, bits) in self.bits.iter_mut().enumerate() {
            let kept = match keep {
                Keep::Nothing => 0,
                Keep::Continuous => u32::MAX,
            };
            let back = *bits & !(kept & !SWITCHES);
            if back == 0 {
                continue;
            }
            let Some(address) = address(position) else {
                continue;
            };
            let mut send = |bit: u32, message: Message| {
                if emit(message.into()) {
                    *bits &= !bit;
                } else {
                    refused += 1;
                }
            };
            for (place, (number, value)) in TRACKED.into_iter().enumerate() {
                let bit = 1 << place;
                if back & bit == 0 {
                    continue;
                }
                if let Some(message) = returned(address, midi1, number, value) {
                    send(bit, message);
                }
            }
            if back & BEND != 0 {
                let message = if midi1 {
                    Message::midi1(address, channel_voice::Message::PitchBend(CENTER_BEND))
                } else {
                    Message::midi2(address, ChannelVoice::PitchBend(BendValue::CENTER))
                };
                send(BEND, message);
            }
            if back & PRESSURE != 0 {
                let message = if midi1 {
                    Message::midi1(address, channel_voice::Message::ChannelPressure(U7::MIN))
                } else {
                    Message::midi2(address, ChannelVoice::ChannelPressure(ControlValue::MIN))
                };
                send(PRESSURE, message);
            }
        }
        refused
    }
}

/// The Control Change that returns controller `number` to `value`.
fn returned(address: Address, midi1: bool, number: u8, value: u8) -> Option<Message> {
    let (controller, value) = (ControllerNumber::new(number)?, U7::new(value)?);
    Some(if midi1 {
        let voice = channel_voice::Message::ControlChange { controller, value };
        Message::midi1(address, voice)
    } else {
        let voice = ChannelVoice::control_change(controller, value.into());
        Message::midi2(address, voice)
    })
}

enum Change {
    /// A bit, and whether its controller is now off its initial value.
    Set(u32, bool),
    Reset,
}

fn index(address: Address) -> usize {
    usize::from(address.group.get()) * CHANNELS + address.channel.index()
}

fn address(position: usize) -> Option<Address> {
    Some(Address {
        group: Group::new(u8::try_from(position / CHANNELS).ok()?)?,
        channel: MidiChannel::new(u8::try_from(position % CHANNELS).ok()?)?,
    })
}

fn controller(controller: ControllerNumber, value: u8) -> Option<Change> {
    if controller == ControllerNumber::RESET_ALL_CONTROLLERS {
        return Some(Change::Reset);
    }
    let place = TRACKED.iter().position(|t| t.0 == controller.get())?;
    let bit = 1 << place;
    let off_initial = if bit & SWITCHES != 0 {
        value >= 64
    } else {
        value != TRACKED[place].1
    };
    Some(Change::Set(bit, off_initial))
}

fn change1(voice: channel_voice::Message) -> Option<Change> {
    match voice {
        channel_voice::Message::ControlChange {
            controller: number,
            value,
        } => controller(number, value.get()),
        channel_voice::Message::PitchBend(bend) => Some(Change::Set(BEND, bend != CENTER_BEND)),
        channel_voice::Message::ChannelPressure(value) => {
            Some(Change::Set(PRESSURE, value != U7::MIN))
        }
        _ => None,
    }
}

fn change2(voice: &ChannelVoice) -> Option<Change> {
    match *voice {
        ChannelVoice::ControlChange {
            controller: number,
            value,
        } => controller(number, (value.get() >> 25) as u8),
        ChannelVoice::PitchBend(value) => Some(Change::Set(BEND, value != BendValue::CENTER)),
        ChannelVoice::ChannelPressure(value) => {
            Some(Change::Set(PRESSURE, value != ControlValue::MIN))
        }
        _ => None,
    }
}

/// The events of other Groups one call passes over while it reads the chases of the Groups. It
/// is past what 16 Groups pass between two checkpoints 4 096 steps apart, so only a clip whose
/// checkpoints are farther apart meets it.
const PASSED: usize = 1 << 16;

/// What a call may still read of a chase.
#[derive(Clone, Copy, Default)]
pub(crate) struct Budget {
    /// The steps the receiver that reads may still take.
    steps: usize,
    /// The events of other Groups that may still be passed over.
    passes: usize,
}

impl Budget {
    /// What one call may read: `steps`, and [`PASSED`] events passed over.
    pub(crate) const fn of_a_call(steps: usize) -> Self {
        Self {
            steps,
            passes: PASSED,
        }
    }
}

/// Where a chase of the position stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Progress {
    /// Settings that the notes at the position sound by are yet to be sent.
    Settings,
    /// Only tuning programs that no Channel has selected are.
    Tunings,
    Done,
}

/// The Group whose state [`Chase::reading`] has, and how far it has read.
#[derive(Clone, Copy)]
struct Loaded {
    group: usize,
    checkpoint: Option<usize>,
    /// How many of the checkpoint's packets are read.
    applied: usize,
    /// Whether all of the checkpoint is.
    restored: bool,
    /// How many of the clip's chased events are.
    read: usize,
}

#[derive(Clone, Copy)]
struct Job {
    /// How many of the clip's chased events are before the position.
    end: usize,
    /// Whether what the output was given is returned first.
    returns: bool,
    /// Whether this is the second pass, of the unselected tuning programs.
    tunings: bool,
    /// Bit `g`: Group `g` is yet to be written in this pass.
    next: u16,
    /// Bit `g`: Group `g` has something for the second pass.
    later: u16,
}

/// The packets written for a Group and yet to be sent.
struct Outbox {
    /// Never longer than the capacity it was made with.
    packets: Vec<Ump>,
    /// The next one.
    at: usize,
    /// The next of the messages that one is sent as.
    part: usize,
    /// Whether a System Exclusive message is part way sent.
    open: bool,
}

/// How far the second pass of a position got: a jump to the same one goes on from there, so
/// that a loop shorter than the pass still gets to its end.
#[derive(Clone, Copy, Default)]
struct Tail {
    end: usize,
    returns: bool,
    /// Bit `g`: Group `g`'s tuning programs are all sent.
    done: u16,
    /// The Group that was part way, and how many of its packets went.
    group: usize,
    sent: usize,
}

/// What a clip has told the channels up to a position, and what is yet to be sent of it.
pub(crate) struct Chase {
    reading: Reading,
    /// Tells the messages of a chase apart.
    classifier: universal::Reader,
    /// What the output may have been told of each Group.
    touched: Box<[Touched; GROUPS]>,
    told: u16,
    /// How many chased events the output has the settings of, or `None` when that is not
    /// known.
    at_state: Option<usize>,
    /// How many chased events are before the clip's next event.
    played: usize,
    loaded: Option<Loaded>,
    job: Option<Job>,
    tail: Tail,
    outbox: Outbox,
}

/// The most packets one Group's returns, program selections and chase are.
fn capacity(tuning: Capacity) -> usize {
    Receiver::<u32>::chase_return_messages(tuning)
        + Receiver::<u32>::chase_messages(tuning)
        + CHANNELS * 8
}

/// Whether `packet`, an event of the clip, may depend on a tuning program that is yet to be
/// sent, or write one that would then be written over: a System Exclusive message, a tuning
/// selection, or a MIDI 1.0 Data Entry, which may be one.
pub(crate) fn waits_for_tunings(packet: Ump) -> bool {
    match packet.decode() {
        Ok(Message::SysEx7(..)) => true,
        Ok(Message::Midi1ChannelVoice(
            _,
            channel_voice::Message::ControlChange { controller, .. },
        )) => matches!(controller.get(), 6 | 38 | 96 | 97),
        Ok(Message::Midi2ChannelVoice(
            _,
            ChannelVoice::RegisteredController { controller, .. }
            | ChannelVoice::RelativeRegisteredController { controller, .. },
        )) => matches!(
            controller,
            Rpn::TUNING_PROGRAM_SELECT | Rpn::TUNING_BANK_SELECT
        ),
        _ => false,
    }
}

/// Pushes `packet` while the outbox has the room it was made with.
fn push_within(packets: &mut Vec<Ump>, capacity: usize, packet: Ump) {
    if packets.len() < capacity {
        packets.push(packet);
    }
}

impl Chase {
    /// A chase for receivers with room for `tuning`. Allocates; nothing else does.
    pub(crate) fn new(tuning: Capacity) -> Self {
        Self {
            reading: Reading::new(tuning),
            classifier: universal::Reader::new(Group::MIN, DeviceId::DEFAULT),
            touched: Box::new([Touched::default(); GROUPS]),
            told: 0,
            at_state: Some(0),
            played: 0,
            loaded: None,
            job: None,
            tail: Tail::default(),
            outbox: Outbox {
                packets: Vec::with_capacity(capacity(tuning)),
                at: 0,
                part: 0,
                open: false,
            },
        }
    }

    /// What the receiver reading the clip refused, cumulative.
    pub(crate) fn losses(&self) -> u64 {
        let losses = self.reading.losses();
        losses.refused.saturating_add(losses.lost)
    }

    /// Says the clip is another one.
    pub(crate) fn forget(&mut self) {
        self.cancel();
        self.loaded = None;
        self.at_state = None;
        self.played = 0;
    }

    /// Drops what is yet to be sent.
    pub(crate) fn cancel(&mut self) {
        if self.job.take().is_some() {
            self.at_state = None;
        }
        self.tail = Tail::default();
        self.outbox.packets.clear();
        self.outbox.at = 0;
        self.outbox.part = 0;
        self.outbox.open = false;
    }

    /// The output's controllers were returned: it has the settings of no position.
    pub(crate) fn returned(&mut self) {
        if self.at_state != Some(0) {
            self.at_state = None;
        }
    }

    /// Whether the chase under way is of the position before event `cursor` of `clip`, with
    /// nothing of the clip played since it started: a jump there goes on with it.
    pub(crate) fn resumes(&self, clip: &ClipTimeline, cursor: usize) -> bool {
        self.progress() == Progress::Settings
            && self
                .job
                .is_some_and(|job| !job.tunings && job.end == chased_before(clip, cursor))
    }

    /// Starts the chase of the position before event `cursor` of `clip`, or goes on with the
    /// one [`resumes`](Self::resumes) says it may.
    pub(crate) fn start(&mut self, clip: &ClipTimeline, cursor: usize) {
        if self.resumes(clip, cursor) {
            return;
        }
        let mut tail = self.tail;
        if self.job.is_some_and(|job| job.tunings) {
            tail.sent = self.outbox.at;
        }
        self.cancel();
        let end = chased_before(clip, cursor);
        let index = clip.index();
        for (touched, more) in self.touched.iter_mut().zip(index.touched.iter()) {
            *touched |= *more;
        }
        self.told |= index.groups;
        // The output has nothing to return when it was told nothing, or just this.
        let returns = !matches!(self.at_state, Some(at) if at == 0 || at == end);
        if tail.end == end && tail.returns == returns {
            self.tail = tail;
        } else {
            self.tail = Tail {
                end,
                returns,
                ..Tail::default()
            };
        }
        self.at_state = None;
        self.played = end;
        self.job = Some(Job {
            end,
            returns,
            tunings: false,
            next: self.told,
            later: 0,
        });
    }

    /// Says that the clip's events up to `cursor` went out.
    pub(crate) fn played_to(&mut self, clip: &ClipTimeline, cursor: usize) {
        self.played = chased_before(clip, cursor);
        if self.job.is_none() && self.at_state.is_some() {
            self.at_state = Some(self.played);
        }
    }

    pub(crate) fn progress(&self) -> Progress {
        match self.job {
            None => Progress::Done,
            Some(job) if job.tunings || (job.next == 0 && job.later != 0) => Progress::Tunings,
            Some(_) => Progress::Settings,
        }
    }

    /// Sends the rest of a System Exclusive message that is part way sent, which nothing may
    /// cut. Returns whether none is left.
    pub(crate) fn finish_message(
        &mut self,
        midi1: bool,
        send: &mut dyn FnMut(Ump) -> bool,
    ) -> bool {
        while self.outbox.open {
            if !self.outbox.send_one(midi1, send) {
                return false;
            }
        }
        true
    }

    /// Reads and sends on towards the position while `budget` lasts and `send` takes what it is
    /// given; the unselected tuning programs only when `tunings`.
    pub(crate) fn work(
        &mut self,
        clip: &ClipTimeline,
        midi1: bool,
        tunings: bool,
        budget: &mut Budget,
        send: &mut dyn FnMut(Ump) -> bool,
    ) {
        loop {
            let Some(job) = self.job else { return };
            if job.tunings && !tunings {
                return;
            }
            while self.outbox.at < self.outbox.packets.len() {
                if !self.outbox.send_one(midi1, send) {
                    return;
                }
            }
            if job.tunings && !self.outbox.packets.is_empty() {
                self.tail.done |= 1 << self.tail.group;
            }
            self.outbox.packets.clear();
            self.outbox.at = 0;
            if job.next == 0 {
                if !job.tunings && job.later != 0 {
                    self.job = Some(Job {
                        tunings: true,
                        next: job.later & !self.tail.done,
                        ..job
                    });
                    continue;
                }
                self.done(clip, job);
                return;
            }
            let group = job.next.trailing_zeros() as usize;
            if !self.load(clip, group, job.end, budget) {
                return;
            }
            let later = self.write(clip, group, job);
            if job.tunings {
                if self.tail.group != group {
                    (self.tail.group, self.tail.sent) = (group, 0);
                }
                self.outbox.at = self.tail.sent.min(self.outbox.packets.len());
            }
            if let Some(now) = &mut self.job {
                now.next &= !(1 << group);
                now.later |= u16::from(later && !job.tunings) << group;
            }
        }
    }

    fn done(&mut self, clip: &ClipTimeline, job: Job) {
        if job.returns {
            // What another clip set is returned: only this one's is left to return.
            self.touched
                .copy_from_slice(clip.index().touched.as_slice());
            self.told = clip.index().groups;
        }
        self.at_state = Some(job.end.max(self.played));
        self.tail = Tail::default();
        self.job = None;
    }

    /// Brings the receiver to Group `group`'s state after `end` chased events: from the
    /// checkpoint before, or on from where it is when that is nearer. Returns whether it is
    /// there.
    fn load(&mut self, clip: &ClipTimeline, group: usize, end: usize, budget: &mut Budget) -> bool {
        let index = clip.index();
        let uses = index.groups & (1 << group) != 0;
        let checkpoint = if uses {
            index
                .checkpoints
                .partition_point(|checkpoint| checkpoint.read <= end)
                .checked_sub(1)
        } else {
            None
        };
        let state = checkpoint.and_then(|at| {
            let checkpoint = index.checkpoints.get(at)?;
            let state = checkpoint.groups.get(place(index.groups, group))?;
            Some((checkpoint.read, state))
        });
        let from = state.map_or(0, |(read, _)| read);
        let goes_on = self.loaded.filter(|loaded| {
            loaded.group == group
                && loaded.read <= end
                && if loaded.restored {
                    loaded.read >= from
                } else {
                    loaded.checkpoint == checkpoint
                }
        });
        let mut loaded = match goes_on {
            Some(loaded) => loaded,
            None => {
                self.reading.reset();
                Loaded {
                    group,
                    checkpoint,
                    applied: 0,
                    restored: false,
                    read: from,
                }
            }
        };
        if !loaded.restored {
            if let Some((_, state)) = state {
                while budget.steps > 0
                    && let Some(&packet) = state.packets.get(loaded.applied)
                {
                    budget.steps = budget.steps.saturating_sub(self.reading.feed(packet));
                    loaded.applied += 1;
                }
                if loaded.applied == state.packets.len() {
                    self.reading.receiver.restore_parser_state(&state.parser);
                    self.reading.selected = state.selected;
                    loaded.restored = true;
                }
            } else {
                loaded.restored = true;
            }
        }
        if !uses {
            loaded.read = end;
        }
        let chased = clip.chased();
        while loaded.restored && loaded.read < end && budget.steps > 0 && budget.passes > 0 {
            let Some(&at) = chased.get(loaded.read) else {
                break;
            };
            let packet = clip.packets()[at as usize].1;
            // Another Group's is only passed over.
            if packet
                .group()
                .is_some_and(|of| usize::from(of.get()) == group)
            {
                budget.steps = budget.steps.saturating_sub(self.reading.feed(packet));
            } else {
                budget.passes -= 1;
            }
            loaded.read += 1;
        }
        self.loaded = Some(loaded);
        loaded.restored && loaded.read == end
    }

    /// Writes into the outbox what `job`'s pass sends of the loaded Group `group`: the returns,
    /// the program selections and the chase. Returns whether some of it is a tuning program no
    /// Channel has selected, which goes in the second pass.
    fn write(&mut self, clip: &ClipTimeline, group: usize, job: Job) -> bool {
        let Some(to) = u8::try_from(group).ok().and_then(Group::new) else {
            return false;
        };
        let uses = clip.index().groups & (1 << group) != 0;
        let selected = self.reading.selected_tunings();
        let capacity = self.outbox.packets.capacity();
        let packets = &mut self.outbox.packets;
        let classifier = &mut self.classifier;
        classifier.reset();
        let mut later = false;
        let mut start = 0;
        // Bit `c`: what is written sets a parameter of Channel `c`.
        let mut parameters = 0_u16;
        let mut push = |packet: Ump| {
            if let Ok(Message::Midi2ChannelVoice(
                address,
                ChannelVoice::RegisteredController { .. }
                | ChannelVoice::AssignableController { .. },
            )) = packet.decode()
            {
                parameters |= 1 << address.channel.index();
            }
            let sysex = matches!(packet.decode(), Ok(Message::SysEx7(..)));
            if sysex && !classifier.is_receiving() {
                start = packets.len();
            }
            // Within the capacity: it is made of the bounds of what is written.
            if (sysex || !job.tunings) && packets.len() < capacity {
                packets.push(of_group(packet, to));
            }
            if sysex && let Some(universal::Received::Message(heard)) = classifier.push(packet) {
                let unselected =
                    stores(&heard.message).is_some_and(|stored| !selected.contains(&stored));
                later |= unselected;
                if unselected != job.tunings {
                    packets.truncate(start);
                }
            }
        };
        if job.returns {
            self.reading
                .receiver
                .chase_returns(&self.touched[group], &mut push);
        }
        if uses {
            if !job.tunings {
                // Of the clip's own Group already.
                for selected in &self.reading.selected {
                    selected.messages().for_each(&mut push);
                }
            }
            self.reading.receiver.chase(&mut push);
        }
        // In the MIDI 1.0 Protocol a parameter is set by selecting it, and a Data Entry of the
        // clip goes to the one selected: the clip's is selected again, or none.
        if clip.is_midi1() && !job.tunings {
            for channel in MidiChannel::all() {
                let selected = &self.reading.selected[channel.index()];
                let mut own = selected.parameter().peekable();
                if uses && own.peek().is_some() {
                    for packet in own.chain(selected.generator_data_lsb()) {
                        push_within(packets, capacity, packet);
                    }
                } else if parameters & (1 << channel.index()) != 0 {
                    let address = Address { group: to, channel };
                    for controller in [101, 100] {
                        let Some(controller) = ControllerNumber::new(controller) else {
                            continue;
                        };
                        let value = U7::MAX;
                        let change = channel_voice::Message::ControlChange { controller, value };
                        push_within(
                            packets,
                            capacity,
                            Ump::from(Message::midi1(address, change)),
                        );
                    }
                }
            }
        }
        later
    }
}

fn chased_before(clip: &ClipTimeline, cursor: usize) -> usize {
    clip.chased()
        .partition_point(|&place| (place as usize) < cursor)
}

/// The most messages one packet of a chase is sent as.
const PARTS: usize = 8;

impl Outbox {
    /// Sends the next message. Returns whether `send` took it.
    fn send_one(&mut self, midi1: bool, send: &mut dyn FnMut(Ump) -> bool) -> bool {
        let Some(&packet) = self.packets.get(self.at) else {
            self.open = false;
            return true;
        };
        let parts = as_sent(packet, midi1);
        if let Some(&Some(part)) = parts.get(self.part) {
            if !send(part) {
                return false;
            }
            self.part += 1;
        }
        if parts.get(self.part).copied().flatten().is_none() {
            self.part = 0;
            self.at += 1;
            if let Ok(Message::SysEx7(_, sent)) = packet.decode() {
                self.open = matches!(sent.form(), Form::Start | Form::Continue);
            }
        }
        true
    }
}

/// The messages `packet` of a chase is sent as, in the MIDI 1.0 Protocol when `midi1`: a
/// SoundFont generator by SoundFont's rule, its value's LSB before its MSB, and any other by the
/// Default Translation.
fn as_sent(packet: Ump, midi1: bool) -> [Option<Ump>; PARTS] {
    let mut parts = [None; PARTS];
    match packet.decode() {
        Ok(message @ Message::Midi2ChannelVoice(address, voice)) if midi1 => {
            if let ChannelVoice::AssignableController { controller, value } = voice
                && controller.bank() == soundfont_nrpn::BANK
                && let Some(changes) = soundfont_nrpn::control_changes(controller.index(), value)
            {
                for (part, (controller, value)) in parts.iter_mut().zip(changes) {
                    let change = channel_voice::Message::ControlChange { controller, value };
                    *part = Some(Ump::from(Message::midi1(address, change)));
                }
            } else if let Ok(messages) = message.to_midi1(Translation::Default) {
                let translated = messages
                    .filter_map(|bytes| byte_stream::parse_exact(address.group, bytes.as_slice()));
                for (part, message) in parts.iter_mut().zip(translated) {
                    *part = Some(Ump::from(message));
                }
            }
        }
        _ => parts[0] = Some(packet),
    }
    parts
}
