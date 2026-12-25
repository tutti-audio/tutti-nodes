//! [`ClipPlayer`].

use core::fmt;
use core::ops::Range;

use tutti_timeline::{Playback, Run, RunCursor, Transport};
use tutti_ump::Ump;
use tutti_units::Frame;
use tutti_universal_sysex::tuning::Capacity;

use crate::chase::{Budget, Chase, Keep, Moved, Progress, waits_for_tunings};
use crate::clip::ClipTimeline;
use crate::ledger::{Counts, NoteLedger, Unmoved};

/// Plays a [`ClipTimeline`] under a transport: each event on the frame playback reaches its beat.
///
/// A DAW's practice, as no specification says how a clip is played; the messages are those of
/// MIDI 1.0 and M2-104.
///
/// - **An event** goes out on the frame [`Transport::next_frame_at`] gives for its beat, as it
///   is. A transport that loops plays the loop's events again each lap.
/// - **A seek, a loop wrap, or a clip in place of another** ends every sounding note with its
///   Note Off on that frame, lifts the pedals, and chases the settings: what the clip's events
///   before the new position tell a receiver is sent, as if the clip had been played to there.
///   Notes begun before the position are not struck again, and their Note Offs are not sent. A
///   play from the middle of a clip chases the same way.
/// - **The chase** is read and written by a General MIDI 2 receiver, for every Group the clip
///   has settings on. For each Group it sends, in this order: what returns the settings the
///   output may have been given
///   ([`chase_returns`](tutti_general_midi::receiver::Receiver::chase_returns)) when it was
///   left elsewhere than at the new position; the last Program Change of every Channel, with the
///   MIDI 1.0 Bank Selects in force for it; and the status there
///   ([`chase`](tutti_general_midi::receiver::Receiver::chase)): each Channel's controllers,
///   pressure, bend, mode, pedals, registered parameters and SoundFont generators, the device's
///   effects, routings, Master settings and tunings. A clip of MIDI 1.0 messages is chased in
///   MIDI 1.0: a SoundFont generator by
///   [`soundfont_nrpn::control_changes`](tutti_ump::soundfont_nrpn::control_changes), and the
///   parameter the clip has selected for Data Entry is selected again. A setting an
///   instrument keeps and a General MIDI 2 receiver does not is not chased.
/// - **What is returned** is what any clip played has set, so another clip's settings go back
///   too, and what a chase set on the way: a Rhythm Channel is a Melody Channel while its
///   controllers are set, and returns to what it was if a jump drops the rest of the chase. A tuning program a clip has stored into goes back to equal temperament: a table an app
///   put there is lost.
/// - **What waits.** Nothing of the clip plays until the settings of every Group are sent, but
///   for the tuning programs that no Channel has selected (other than program 0 of bank 0).
///   Those follow, after each call's events. A System Exclusive message of the clip, a tuning
///   selection, and in the MIDI 1.0 Protocol a Data Entry, may depend on them: it waits until
///   they are sent, and what comes after it in the clip waits with it.
/// - **A long chase** takes more than one call. Each reads
///   [`CHASE_STEPS`](ClipPlayer::CHASE_STEPS) steps at the most, one for a message or event and
///   64 for one that completes a System Exclusive message; a note takes none. It writes 4 096
///   packets and the rest of the piece that reaches them, a Group's chase being written in the
///   pieces of
///   [`chase_pieces`](tutti_general_midi::receiver::Receiver::chase_pieces): the System
///   message, each tuning program by itself, 68 packets at the most, and every other setting in
///   one, which is not split and is 11 437 packets at the most. A Group's chase
///   reads the status at the checkpoint before the position, then the clip's events since, which
///   are at most 1 024 steps or one for each message of that status over all Groups, whichever
///   is more. So **the chase is done in the call of the jump**, and the notes of the new
///   position are on their frames, when that status takes at most 2 000 messages, what is sent
///   before the notes is at most 4 096 packets and the output takes it. A clip with no tunings is well within that, unless it sets most of what
///   there is on most of 256 Channels. What the output refuses of a chase is not lost: it is
///   sent in a later call. The notes end and the pedals lift on the frame of the jump; what the
///   clip has from the new position on waits, and goes out late on the frame the chase is done.
///   A jump elsewhere before then drops what is yet to be sent and starts over, returning
///   what was, and a loop that wraps to the same position goes on where it was.
/// - **Stop** drops what is yet to be sent of a chase, ends every sounding note, and returns the
///   pedals, the bend, the pressure and every controller the clip moved (MIDI 1.0 Detailed
///   Specification, "Stop Message"). What a cut chase had changed only on its way goes back
///   too: a Rhythm Channel it had made a Melody Channel is sent the Program Change that was still
///   to come, and in the MIDI 1.0 Protocol the clip's parameter, or none, is selected again. A
///   message part way sent is finished first. What the output refuses then is sent by later
///   calls while the transport is stopped, and a play before that chases anew, which returns it.
///
/// What the output refuses is counted; a refused Note Off is kept and sent again, and so is a
/// refused return of a controller while the transport is stopped.
///
/// [`process`](Self::process) takes a number of steps of the order of the clip's events in the
/// span. For a chase it reads [`CHASE_STEPS`](Self::CHASE_STEPS) steps and passes over 65 536
/// events of other Groups at the most, each Group's chase reading only its own, and it writes
/// 4 096 packets of it and the rest of one piece. It allocates nothing.
///
/// ```
/// use tutti_midi_effects::{ClipPlayer, ClipTimeline};
/// use tutti_midi_effects::tutti_midi_file::clip::Timeline;
/// use tutti_midi_effects::tutti_timeline::{Playback, Transport};
/// use tutti_tempo::TempoMap;
/// use tutti_ump::Ump;
/// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
///
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
/// let transport = Transport::new(tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512))
///     .with_playback(playing)?;
/// let on = Ump::masked([0x2090_3C64, 0, 0, 0]);
/// let mut timeline = Timeline::default();
/// timeline.packets = vec![(Beat::new(0.5), on)];
/// let clip = ClipTimeline::try_from(&timeline)?;
/// let mut player = ClipPlayer::new(128);
/// let mut out = Vec::new();
/// player.process(&clip, &transport, Frame::ZERO..Frame::new(12_001), |at, packet| {
///     out.push((at.get(), packet));
///     true
/// });
/// assert_eq!(out, [(12_000, on)]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct ClipPlayer {
    ledger: NoteLedger,
    /// Where the transport jumps, span after span.
    jumps: RunCursor,
    chase: Chase,
    /// What the output was given that is off its initial value.
    sent: Moved,
    /// The next event of the clip.
    cursor: usize,
    /// Whether the cursor is at the transport's position.
    playing: bool,
    /// The losses of the chase's receiver already among `refused`.
    lost: u64,
    /// What a chase may still read in this call.
    budget: Budget,
    /// Whether what was last played is of the MIDI 1.0 Protocol.
    midi1: bool,
    refused: u64,
}

impl fmt::Debug for ClipPlayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClipPlayer")
            .field("cursor", &self.cursor)
            .field("playing", &self.playing)
            .field("chasing", &self.chase.progress())
            .field("counts", &self.counts())
            .finish_non_exhaustive()
    }
}

impl ClipPlayer {
    /// The most steps one [`process`](Self::process) reads for a chase: one for each message
    /// of a checkpoint and each event of the clip since that is not a note's, 64 for one that
    /// completes a System Exclusive message.
    pub const CHASE_STEPS: usize = 4096;

    /// A player that keeps at most `notes` notes sounding. It plays the events of every Group.
    ///
    /// Its chases are read by a receiver with room for one bank of 128 tuning programs
    /// ([`with_tuning`](Self::with_tuning)).
    #[must_use]
    pub fn new(notes: usize) -> Self {
        Self {
            ledger: NoteLedger::new(notes),
            jumps: RunCursor::default(),
            chase: Chase::new(Capacity::DEFAULT),
            sent: Moved::new(),
            cursor: 0,
            playing: false,
            lost: 0,
            budget: Budget::default(),
            midi1: false,
            refused: 0,
        }
    }

    /// A player whose chases are read with room for `tuning`'s tuning programs. A tuning
    /// message or selection past it is not chased, and is counted among
    /// [`counts`](Self::counts)' refused messages. It allocates: what follows is what the room
    /// costs.
    ///
    /// - **Memory**: 512 bytes a program. A chase is written a piece at a time, so the room
    ///   for what is yet to be sent is that of the largest piece whatever the room for tunings:
    ///   11,506 packets of 16 bytes, the
    ///   [`chase_messages`](tutti_general_midi::receiver::Receiver::chase_messages) of a
    ///   receiver with room for one tuning program. A piece is one program, 68 packets at the
    ///   most, or settings that receiver has all of.
    /// - **Time**: each chase of a Group looks at every program, and writes those the clip
    ///   changed, 68 packets each, over the calls ([`ClipPlayer`], "A long chase").
    #[must_use]
    pub fn with_tuning(mut self, tuning: Capacity) -> Self {
        self.chase = Chase::new(tuning);
        self
    }

    /// What was refused or dropped so far: the ledger's counts, with the refused messages of a
    /// chase among `refused_messages`. A Note Off of a note a seek ended is among
    /// `unmatched_note_offs`.
    #[must_use]
    pub fn counts(&self) -> Counts {
        let mut counts = self.ledger.counts();
        counts.refused_messages = counts.refused_messages.saturating_add(self.refused);
        counts
    }

    /// Gives `emit` what ends every note sounding, and changes nothing: a Note Off for each, and
    /// what lifts the pedals the output was left with that keep notes sounding
    /// ([`NoteLedger::releases`](crate::NoteLedger::releases) has the rules), whether the clip's
    /// events or a chase pressed them.
    pub fn releases(&self, emit: impl FnMut(Ump) -> bool) {
        self.ledger.releases(emit);
    }

    /// The most messages [`releases`](Self::releases) gives.
    #[must_use]
    pub fn max_releases(&self) -> usize {
        self.ledger.max_releases()
    }

    /// Says that the clip is another one from the next [`process`](Self::process) on, which ends
    /// the notes of the one before and chases the new one.
    pub fn clip_replaced(&mut self) {
        self.chase.forget();
        self.playing = false;
    }

    /// Whether nothing is to be sent until `transport` changes.
    #[must_use]
    pub fn is_idle(&self, transport: &Transport) -> bool {
        matches!(transport.playback(), Playback::Stopped { .. })
            && !self.playing
            && self.ledger.pending_offs() == 0
            && self.sent.is_clear()
            && self.chase.progress() == Progress::Done
            && !self.chase.has_way_back()
    }

    /// Gives `emit` what `clip` plays in the frames of `span` under `transport`, in the order of
    /// their frames; `emit` answers whether it took the packet.
    pub fn process(
        &mut self,
        clip: &ClipTimeline,
        transport: &Transport,
        span: Range<Frame>,
        mut emit: impl FnMut(Frame, Ump) -> bool,
    ) {
        let (start, end) = (span.start, span.end);
        self.budget = Budget::of_a_call(Self::CHASE_STEPS);
        self.ledger.flush(|packet| emit(start, packet));
        if matches!(transport.playback(), Playback::Stopped { .. }) {
            self.playing = false;
            // What is part way sent is finished: nothing may cut a System Exclusive message.
            let ledger = &mut self.ledger;
            if !self.chase.stop(clip, self.midi1, &mut |packet| {
                past_the_ledger(ledger, packet, |packet| emit(start, packet))
            }) {
                return;
            }
            if !self.sent.is_clear() {
                self.chase.returned();
            }
            self.ledger.release_all(|packet| emit(start, packet));
            let ledger = &mut self.ledger;
            let refused = self
                .sent
                .give_back(self.midi1, Keep::Nothing, &mut |packet| {
                    past_the_ledger(ledger, packet, |packet| emit(start, packet))
                });
            self.refused = self.refused.saturating_add(refused);
            let ledger = &mut self.ledger;
            self.chase.send_back(self.midi1, &mut |packet| {
                past_the_ledger(ledger, packet, |packet| emit(start, packet))
            });
            return;
        }
        // Nothing may cut a System Exclusive message, so the rest of one goes first.
        let ledger = &mut self.ledger;
        let finished = self.chase.finish_message(self.midi1, &mut |packet| {
            past_the_ledger(ledger, packet, |packet| emit(start, packet))
        });
        if !finished {
            return;
        }
        self.midi1 = clip.is_midi1();
        let mut jumps = self
            .jumps
            .runs(transport, span)
            .filter(Run::jumped)
            .map(|run| run.frames().start)
            .peekable();
        if !self.playing {
            // A jump on the first frame is where playback starts from.
            while jumps.next_if(|&at| at <= start).is_some() {}
            self.locate(clip, transport, start, &mut emit);
        } else if self.chase.progress() == Progress::Settings && jumps.peek() != Some(&start) {
            self.catch_up(clip, false, start, &mut emit);
        }
        let mut from = start;
        loop {
            let jump = jumps.next();
            let to = jump.map_or(end, |at| at.clamp(from, end));
            // What waits for the settings at the position is played once they are there.
            if self.chase.progress() != Progress::Settings {
                self.play(clip, transport, from..to, &mut emit);
            }
            if jump.is_none() {
                break;
            }
            self.locate(clip, transport, to, &mut emit);
            from = to;
        }
        // The tuning programs nothing has selected go after the block's events.
        if self.chase.progress() == Progress::Tunings && end > start {
            self.catch_up(clip, true, Frame::new(end.get() - 1), &mut emit);
        }
        let lost = self.chase.losses();
        self.refused = self.refused.saturating_add(lost.saturating_sub(self.lost));
        self.lost = lost;
    }

    /// Goes on from where the transport is at `at`: ends the notes, and tells the output the
    /// status of the controllers there.
    fn locate(
        &mut self,
        clip: &ClipTimeline,
        transport: &Transport,
        at: Frame,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        self.ledger.release_all(|packet| emit(at, packet));
        let beat = transport.position_at(at).beat.get();
        // An event less than a frame behind the position is on this frame.
        let frame = transport
            .frames_per_beat_at(at)
            .map_or(0.0, |fpb| 1.0 / fpb.get());
        let after = beat - frame * (1.0 - 1e-6);
        self.cursor = clip.packets().partition_point(|e| e.0.get() <= after);
        self.playing = true;
        // A loop may wrap before the chase of where it starts is over: it goes on, and what it
        // has sent stays.
        if !self.chase.resumes(clip, self.cursor) {
            // A pedal down would keep the notes just ended sounding.
            let ledger = &mut self.ledger;
            let lifted = self
                .sent
                .give_back(self.midi1, Keep::Continuous, &mut |packet| {
                    past_the_ledger(ledger, packet, |packet| emit(at, packet))
                });
            self.refused = self.refused.saturating_add(lifted);
        }
        self.chase.start(clip, self.cursor);
        self.catch_up(clip, false, at, emit);
    }

    /// Reads and sends on towards the status at the position, on frame `at`; the tuning
    /// programs nothing has selected only when `tunings`.
    fn catch_up(
        &mut self,
        clip: &ClipTimeline,
        tunings: bool,
        at: Frame,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        let (ledger, sent) = (&mut self.ledger, &mut self.sent);
        self.chase
            .work(clip, self.midi1, tunings, &mut self.budget, &mut |packet| {
                let taken = past_the_ledger(ledger, packet, |packet| emit(at, packet));
                if taken {
                    sent.sent(packet);
                }
                taken
            });
    }

    /// The events whose beats playback reaches in `span`.
    fn play(
        &mut self,
        clip: &ClipTimeline,
        transport: &Transport,
        span: Range<Frame>,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        if span.is_empty() {
            return;
        }
        let position = transport.position_at(span.start).beat;
        let tunings_to_come = self.chase.progress() == Progress::Tunings;
        while let Some(&(beat, packet)) = clip.packets().get(self.cursor) {
            if tunings_to_come && waits_for_tunings(packet) {
                break;
            }
            let at = if beat <= position {
                Some(span.start)
            } else {
                transport.next_frame_at(beat, span.start)
            };
            let Some(at) = at.filter(|&at| at < span.end) else {
                break;
            };
            self.cursor += 1;
            let sent = &mut self.sent;
            self.ledger.receive(packet, &Unmoved, |packet| {
                let taken = emit(at, packet);
                if taken {
                    sent.sent(packet);
                }
                taken
            });
        }
        self.chase.played_to(clip, self.cursor);
    }
}

/// Sends a packet the ledger does not read, and tells it of one the output took.
fn past_the_ledger(ledger: &mut NoteLedger, packet: Ump, emit: impl FnOnce(Ump) -> bool) -> bool {
    let taken = emit(packet);
    if taken {
        ledger.passed(packet);
    }
    taken
}
