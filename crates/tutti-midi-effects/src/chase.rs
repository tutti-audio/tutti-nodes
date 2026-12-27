//! What a [`ClipPlayer`](crate::ClipPlayer) sends to bring its output where its clip is: the
//! paced chase of the General MIDI 2 MPE receiver that reads the clip, against a record of what
//! the output was sent, for each Group.

use alloc::boxed::Box;
use core::ops::ControlFlow;

use tutti_general_midi::mpe::{self, ChaseCursor};
use tutti_general_midi::receiver::Modes;
use tutti_midi1::channel_voice;
use tutti_midi1::parameter_number::Rpn;
use tutti_ump::midi2::ChannelVoice;
use tutti_ump::stream::Protocol;
use tutti_ump::{Form, Group, Message, Ump};
use tutti_universal_sysex::tuning::Capacity;
use tutti_universal_sysex::{DeviceId, universal};

use crate::clip::ClipTimeline;
use crate::index::place;
use crate::reading::{GROUPS, Reading, config};

/// The events of other Groups one call passes over while it reads the chases of the Groups. It
/// is past what 16 Groups pass between two checkpoints 4 096 steps apart, so only a clip whose
/// checkpoints are farther apart meets it.
const PASSED: usize = 1 << 16;

/// The packets of a chase one call writes.
const PACKETS: usize = 4096;

/// What a call may still read and write of a chase.
#[derive(Clone, Copy, Default)]
pub(crate) struct Budget {
    /// The steps the receiver that reads may still take.
    steps: usize,
    /// The events of other Groups that may still be passed over.
    passes: usize,
    /// The packets that may still be written.
    writes: usize,
}

impl Budget {
    /// What one call may read, `steps` and [`PASSED`] events passed over, and write,
    /// [`PACKETS`].
    pub(crate) const fn of_a_call(steps: usize) -> Self {
        Self {
            steps,
            passes: PASSED,
            writes: PACKETS,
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

/// What the output was sent of one Group.
struct Told {
    record: Box<mpe::Checkpoint>,
    /// The System Exclusive messages of the clip on their way into the record.
    reader: universal::Reader,
}

/// The passes of a job over its Groups.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pass {
    /// The pedals and switches left down are lifted.
    Lift,
    /// All that notes sound by.
    Settings,
    /// The tuning programs no Channel has selected, while the clip plays on.
    Tunings,
    /// The pedals and switches left down are lifted, at a stop.
    LiftToStart,
    /// Everything back to where a receiver starts.
    Back,
}

#[derive(Clone, Copy)]
struct Job {
    pass: Pass,
    /// How many of the clip's chased events are before the position.
    end: usize,
    /// Bit `g`: Group `g` is yet to be walked in this pass.
    next: u16,
}

/// The walk of one Group that is part way.
#[derive(Clone, Copy)]
struct Walk {
    group: usize,
    to_start: bool,
    cursor: ChaseCursor,
    /// Its job was dropped: the walk ends with the message it is part way through.
    dropped: bool,
}

/// What a clip has told the channels up to a position, and what is yet to be sent of it.
pub(crate) struct Chase {
    /// The room for tuning programs, and the modes, that it was made with.
    made: (Capacity, Modes),
    reading: Reading,
    told: Box<[Told]>,
    /// Bit `g`: the output was sent something of Group `g` since it was last at the start.
    sounding: u16,
    /// Bit `g`: it may have been sent a tuning program of Group `g`.
    tuned: u16,
    /// How many chased events are before the clip's next event.
    played: usize,
    loaded: Option<Loaded>,
    job: Option<Job>,
    walk: Option<Walk>,
    /// A packet of a walk that the output refused. The record has it, so it goes first.
    pending: Option<Ump>,
    /// Whether a System Exclusive message of a walk is part way sent.
    open: bool,
    /// The packets of a stop that the output refused.
    refused: u64,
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

impl Told {
    fn sent(&mut self, packet: Ump) {
        match packet.decode() {
            Ok(Message::Midi1ChannelVoice(address, voice)) => {
                if let Some(voice) = self.record.translate(address.channel, voice) {
                    self.record.record_sent(address.channel, voice);
                }
            }
            Ok(Message::Midi2ChannelVoice(address, voice)) => {
                self.record.record_sent(address.channel, voice);
            }
            _ => {
                if let Some(universal::Received::Message(heard)) = self.reader.push(packet) {
                    self.record.record_sent_universal(&heard);
                }
            }
        }
    }
}

impl Chase {
    /// A chase for receivers in `modes` with room for `tuning`. Allocates; nothing else does.
    pub(crate) fn new(tuning: Capacity, modes: Modes) -> Self {
        let told = (0..16)
            .filter_map(Group::new)
            .map(|group| Told {
                record: Box::new(mpe::Checkpoint::new(config(tuning, modes))),
                reader: universal::Reader::new(group, DeviceId::DEFAULT),
            })
            .collect();
        const { assert!(GROUPS == 16) };
        Self {
            made: (tuning, modes),
            reading: Reading::new(tuning, modes),
            told,
            sounding: 0,
            tuned: 0,
            played: 0,
            loaded: None,
            job: None,
            walk: None,
            pending: None,
            open: false,
            refused: 0,
        }
    }

    /// The room for tuning programs, and the modes, it was made with.
    pub(crate) const fn made_with(&self) -> (Capacity, Modes) {
        self.made
    }

    /// What the receiver reading the clip refused, and the output of a stop, cumulative.
    pub(crate) fn losses(&self) -> u64 {
        let losses = self.reading.losses();
        let lost = losses.refused.saturating_add(losses.lost);
        lost.saturating_add(self.refused)
    }

    /// Records a packet of the clip, or of the end of its notes, that the output took.
    pub(crate) fn sent(&mut self, packet: Ump) {
        let Some(group) = packet.group().map(|group| usize::from(group.get())) else {
            return;
        };
        if let Some(told) = self.told.get_mut(group) {
            told.sent(packet);
            self.sounding |= 1 << group;
        }
    }

    /// Says the clip is another one.
    pub(crate) fn forget(&mut self) {
        self.replace_job(None);
        self.loaded = None;
        self.played = 0;
    }

    /// Takes up `job` in place of the one under way. A message its walk is part way through is
    /// finished first, by that walk ([`finish_message`](Self::finish_message)).
    fn replace_job(&mut self, job: Option<Job>) {
        self.job = job;
        if let Some(walk) = &mut self.walk {
            walk.dropped = true;
        }
    }

    /// Whether the chase under way is of the position before event `cursor` of `clip`, with
    /// nothing of the clip played since it started: a jump there goes on with it.
    pub(crate) fn resumes(&self, clip: &ClipTimeline, cursor: usize) -> bool {
        self.progress() == Progress::Settings
            && self
                .job
                .is_some_and(|job| job.end == chased_before(clip, cursor))
    }

    /// Starts the chase of the position before event `cursor` of `clip`, or goes on with the
    /// one [`resumes`](Self::resumes) says it may.
    pub(crate) fn start(&mut self, clip: &ClipTimeline, cursor: usize) {
        if self.resumes(clip, cursor) {
            return;
        }
        let end = chased_before(clip, cursor);
        self.tuned |= clip.index().tuned;
        self.played = end;
        self.replace_job(Some(Job {
            pass: Pass::Lift,
            end,
            next: self.sounding,
        }));
    }

    /// Starts to bring the output back to where a receiver starts, if it was sent anything.
    pub(crate) fn go_back(&mut self) {
        let returning = self
            .job
            .is_some_and(|job| matches!(job.pass, Pass::LiftToStart | Pass::Back));
        if returning || (self.job.is_none() && self.sounding == 0) {
            return;
        }
        self.replace_job(Some(Job {
            pass: Pass::LiftToStart,
            end: 0,
            next: self.sounding,
        }));
    }

    /// Says that the clip's events up to `cursor` went out.
    pub(crate) fn played_to(&mut self, clip: &ClipTimeline, cursor: usize) {
        self.played = chased_before(clip, cursor);
    }

    pub(crate) fn progress(&self) -> Progress {
        match self.job.map(|job| job.pass) {
            None | Some(Pass::LiftToStart | Pass::Back) => Progress::Done,
            Some(Pass::Lift | Pass::Settings) => Progress::Settings,
            Some(Pass::Tunings) => Progress::Tunings,
        }
    }

    /// Whether nothing is to be sent, and nothing to be returned at a stop.
    pub(crate) fn is_idle(&self) -> bool {
        self.job.is_none() && self.pending.is_none() && !self.open && self.sounding == 0
    }

    /// Sends the rest of the message a walk is part way through. Returns whether no System
    /// Exclusive message is part way sent, which nothing may cut.
    pub(crate) fn finish_message(&mut self, send: &mut dyn FnMut(Ump) -> bool) -> bool {
        if !self.flush(send) {
            return !self.open;
        }
        let Self {
            reading,
            told,
            walk,
            pending,
            open,
            ..
        } = self;
        if let Some(part) = walk
            && let Some(told) = told.get_mut(part.group)
        {
            // A message is a few packets, so it is not paced.
            let mut budget = Budget {
                writes: usize::MAX,
                ..Budget::default()
            };
            let emit = emitter(pending, open, &mut budget, send);
            // The record has the reading receiver's room.
            let _ = reading
                .receiver
                .finish_message(&mut *told.record, &mut part.cursor, emit);
            if pending.is_none() && part.dropped {
                *walk = None;
            }
        }
        !*open
    }

    /// Sends the packet the output last refused. Returns whether none is left.
    fn flush(&mut self, send: &mut dyn FnMut(Ump) -> bool) -> bool {
        if let Some(packet) = self.pending {
            if !send(packet) {
                return false;
            }
            self.pending = None;
            self.open = opens(packet, self.open);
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
        // What a dropped walk began goes before a new one is made.
        if !self.finish_message(send) || self.pending.is_some() {
            return;
        }
        while let Some(job) = self.job {
            if job.pass == Pass::Tunings && !tunings {
                return;
            }
            if job.next == 0 {
                self.next_pass(clip, job);
                continue;
            }
            if budget.writes == 0 {
                return;
            }
            let group = job.next.trailing_zeros() as usize;
            // The second walk reads the clip on to where it has played, so that its source has
            // heard what the record has.
            let end = match job.pass {
                Pass::Settings => Some(job.end),
                Pass::Tunings => Some(self.played),
                Pass::Lift | Pass::LiftToStart | Pass::Back => None,
            };
            if let Some(end) = end
                && !self.load(clip, group, end, budget)
            {
                return;
            }
            let done = if matches!(job.pass, Pass::Lift | Pass::LiftToStart) {
                self.lift(group, midi1, budget, send)
            } else {
                self.walk_on(group, job.pass == Pass::Back, midi1, budget, send)
            };
            if !done {
                let stopping = matches!(job.pass, Pass::LiftToStart | Pass::Back);
                if stopping && self.pending.is_some() {
                    self.refused = self.refused.saturating_add(1);
                }
                return;
            }
            self.walk = None;
            if job.pass == Pass::Back {
                self.sounding &= !(1 << group);
                // The next chase writes all it wrote to a fresh output.
                if let Some(told) = self.told.get_mut(group) {
                    told.record.reset();
                    told.reader.reset();
                }
            }
            self.job = Some(Job {
                next: job.next & !(1 << group),
                ..job
            });
        }
    }

    /// Goes on from a pass that has walked all its Groups.
    fn next_pass(&mut self, clip: &ClipTimeline, job: Job) {
        let groups = self.sounding | clip.index().groups;
        self.job = match job.pass {
            Pass::Lift => Some(Job {
                pass: Pass::Settings,
                next: groups,
                ..job
            }),
            // Only a Group that may have a tuning program stored has any for a second walk.
            Pass::Settings => Some(Job {
                pass: Pass::Tunings,
                next: groups & self.tuned,
                ..job
            }),
            Pass::Tunings => None,
            Pass::LiftToStart => Some(Job {
                pass: Pass::Back,
                next: self.sounding,
                ..job
            }),
            Pass::Back => {
                self.tuned = 0;
                None
            }
        };
    }

    /// Lifts the switches the output has down on `group`. Returns whether all are.
    fn lift(
        &mut self,
        group: usize,
        midi1: bool,
        budget: &mut Budget,
        send: &mut dyn FnMut(Ump) -> bool,
    ) -> bool {
        let Self {
            reading,
            told,
            pending,
            open,
            ..
        } = self;
        let (Some(cursor), Some(told)) = (cursor(group, midi1), told.get_mut(group)) else {
            return true;
        };
        let emit = emitter(pending, open, budget, send);
        // The record has the reading receiver's room.
        reading
            .receiver
            .lift_switches(&mut *told.record, &cursor, emit)
            .map_or(true, |flow| flow.is_continue())
    }

    /// Walks `group` on: towards where the reading receiver is, or back to its start. A walk
    /// part way goes on in the protocol it was made with; `midi1` is for a new one. Returns
    /// whether the walk is over.
    fn walk_on(
        &mut self,
        group: usize,
        to_start: bool,
        midi1: bool,
        budget: &mut Budget,
        send: &mut dyn FnMut(Ump) -> bool,
    ) -> bool {
        let going = self
            .walk
            .is_some_and(|walk| walk.group == group && walk.to_start == to_start);
        if !going {
            let Some(mut cursor) = cursor(group, midi1) else {
                return true;
            };
            if self.job.is_some_and(|job| job.pass == Pass::Settings) {
                cursor = cursor.without_unselected_tuning();
            }
            self.walk = Some(Walk {
                group,
                to_start,
                cursor,
                dropped: false,
            });
        }
        let Self {
            reading,
            told,
            walk,
            pending,
            open,
            sounding,
            ..
        } = self;
        let (Some(walk), Some(told)) = (walk, told.get_mut(group)) else {
            return true;
        };
        *sounding |= 1 << group;
        let emit = emitter(pending, open, budget, send);
        let receiver = &reading.receiver;
        let flow = if walk.to_start {
            receiver.chase_to_start_paced(&mut *told.record, &mut walk.cursor, emit)
        } else {
            receiver.chase_paced(&mut *told.record, &mut walk.cursor, emit)
        };
        // The record has the reading receiver's room.
        flow.map_or(true, |flow| flow.is_continue())
    }

    /// Brings the receiver to Group `group`'s state after `end` chased events: from the
    /// checkpoint before, or on from where it is when that is nearer. Returns whether it is
    /// there.
    fn load(&mut self, clip: &ClipTimeline, group: usize, end: usize, budget: &mut Budget) -> bool {
        let index = clip.index();
        let uses = index.groups & (1 << group) != 0;
        // Checkpoints read in other modes are not what this receiver would have: the clip is
        // read from its start.
        let checkpoint = if uses && index.modes == self.made.1 {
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
                    budget.steps = budget.steps.saturating_sub(self.reading.feed(packet).steps);
                    loaded.applied += 1;
                }
                if loaded.applied == state.packets.len() {
                    self.reading.receiver.restore_parser_state(&state.parser);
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
                budget.steps = budget.steps.saturating_sub(self.reading.feed(packet).steps);
            } else {
                budget.passes -= 1;
            }
            loaded.read += 1;
        }
        self.loaded = Some(loaded);
        loaded.restored && loaded.read == end
    }
}

/// A new walk of Group `group`.
fn cursor(group: usize, midi1: bool) -> Option<ChaseCursor> {
    let group = u8::try_from(group).ok().and_then(Group::new)?;
    let protocol = if midi1 {
        Protocol::Midi1
    } else {
        Protocol::Midi2
    };
    Some(ChaseCursor::new(protocol).with_group(group))
}

/// Whether a System Exclusive message is part way sent after `packet`, where `open` says it was
/// before.
fn opens(packet: Ump, open: bool) -> bool {
    match packet.decode() {
        Ok(Message::SysEx7(_, sent)) => matches!(sent.form(), Form::Start | Form::Continue),
        _ => open,
    }
}

/// The visitor of a walk: it sends each packet, keeps one the output refuses, and stops with the
/// last packet of the budget.
fn emitter<'a>(
    pending: &'a mut Option<Ump>,
    open: &'a mut bool,
    budget: &'a mut Budget,
    send: &'a mut dyn FnMut(Ump) -> bool,
) -> impl FnMut(Ump) -> ControlFlow<()> + 'a {
    move |packet| {
        budget.writes = budget.writes.saturating_sub(1);
        if !send(packet) {
            *pending = Some(packet);
            return ControlFlow::Break(());
        }
        *open = opens(packet, *open);
        if budget.writes == 0 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }
}

fn chased_before(clip: &ClipTimeline, cursor: usize) -> usize {
    clip.chased()
        .partition_point(|&place| (place as usize) < cursor)
}
