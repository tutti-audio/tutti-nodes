//! [`ClipPlayer`].

use core::fmt;
use core::ops::Range;

use tutti_timeline::{Playback, Run, RunCursor, Transport};
use tutti_ump::{Group, Ump};
use tutti_units::Frame;

use crate::chase::{Chase, Keep, Moved};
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
///   Note Off on that frame, lifts the pedals, and chases the controllers: what the clip's events
///   before the new position tell a receiver is sent, as if the clip had been played to there.
///   Notes begun before the position are not struck again, and their Note Offs are not sent. A
///   play from the middle of a clip chases the same way.
/// - **The chase** is the General MIDI 2 receiver's
///   ([`chase`](tutti_general_midi::receiver::Receiver::chase)) for one Group: each Channel's
///   controllers, pressure, bend, mode, pedals and registered parameters, and the device's
///   effects and routings. The last Program Change of every Group and Channel goes with it, with
///   the MIDI 1.0 Bank Selects in force for it. A clip of MIDI 1.0 messages is chased in MIDI
///   1.0. A controller the clip had moved and has not moved by the new position returns to its
///   initial value in General MIDI 2.
/// - **A long chase** takes more than one call: each reads
///   [`CHASE_STEPS`](ClipPlayer::CHASE_STEPS) steps of the clip's events at the most, and goes
///   on where the last one ended. An event of a note takes no step, a packet that completes a
///   System Exclusive message 64, any other one. The notes end and the pedals lift on
///   the frame of the jump. The returns and the chase go out on the first frame of the call that
///   reads the last event, followed on that frame by what the clip has from the new position to
///   there, late. A jump before then starts over at its own position, and reads again only when
///   that is before what is read. A play forward from the clip's start needs no chase, and a
///   loop reads to its start once.
/// - **Stop** ends every sounding note, and returns the pedals, the bend, the pressure and every
///   controller the clip moved (MIDI 1.0 Detailed Specification, "Stop Message").
///
/// What the output refuses is counted; a refused Note Off is kept and sent again, and so is a
/// refused return of a controller while the transport is stopped.
///
/// [`process`](Self::process) takes a number of steps of the order of the clip's events in the
/// span, and of [`CHASE_STEPS`](Self::CHASE_STEPS) at the most for a chase.
///
/// ```
/// use tutti_midi_effects::{ClipPlayer, ClipTimeline};
/// use tutti_midi_effects::tutti_midi_file::clip::Timeline;
/// use tutti_midi_effects::tutti_timeline::{Playback, Transport};
/// use tutti_tempo::TempoMap;
/// use tutti_ump::{Group, Ump};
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
/// let mut player = ClipPlayer::new(Group::MIN, 128);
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
    /// Whether the chase of the position is not yet read and sent.
    chasing: bool,
    /// The steps a chase may still take in this call.
    steps: usize,
    /// Whether what was last played is of the MIDI 1.0 Protocol.
    midi1: bool,
    refused: u64,
}

impl fmt::Debug for ClipPlayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClipPlayer")
            .field("cursor", &self.cursor)
            .field("playing", &self.playing)
            .field("counts", &self.counts())
            .finish_non_exhaustive()
    }
}

impl ClipPlayer {
    /// The most steps one [`process`](Self::process) reads for a chase: one for each event of
    /// the clip that is not a note's, 64 for one that completes a System Exclusive message.
    pub const CHASE_STEPS: usize = 1024;

    /// A player that chases the controllers of `group` and keeps at most `notes` notes sounding.
    /// It plays the events of every Group.
    #[must_use]
    pub fn new(group: Group, notes: usize) -> Self {
        Self {
            ledger: NoteLedger::new(notes),
            jumps: RunCursor::default(),
            chase: Chase::new(group),
            sent: Moved::new(),
            cursor: 0,
            playing: false,
            chasing: false,
            steps: 0,
            midi1: false,
            refused: 0,
        }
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
        self.steps = Self::CHASE_STEPS;
        self.ledger.flush(|packet| emit(start, packet));
        if matches!(transport.playback(), Playback::Stopped { .. }) {
            self.playing = false;
            self.ledger.release_all(|packet| emit(start, packet));
            let ledger = &mut self.ledger;
            let refused = self
                .sent
                .give_back(self.midi1, Keep::Nothing, &mut |packet| {
                    past_the_ledger(ledger, packet, |packet| emit(start, packet))
                });
            self.refused = self.refused.saturating_add(refused);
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
        } else if self.chasing && jumps.peek() != Some(&start) {
            self.catch_up(clip, start, &mut emit);
        }
        let mut from = start;
        loop {
            let jump = jumps.next();
            let to = jump.map_or(end, |at| at.clamp(from, end));
            // What a chase has not reached is played once it has.
            if !self.chasing {
                self.play(clip, transport, from..to, &mut emit);
            }
            if jump.is_none() {
                break;
            }
            self.locate(clip, transport, to, &mut emit);
            from = to;
        }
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
        self.chasing = true;
        self.catch_up(clip, at, emit);
        if self.chasing {
            // A pedal down would keep the notes just ended sounding.
            let ledger = &mut self.ledger;
            let lifted = self
                .sent
                .give_back(self.midi1, Keep::Continuous, &mut |packet| {
                    past_the_ledger(ledger, packet, |packet| emit(at, packet))
                });
            self.refused = self.refused.saturating_add(lifted);
        }
    }

    /// Reads on towards the cursor, and once there sends what tells the output the status at it,
    /// on frame `at`.
    fn catch_up(
        &mut self,
        clip: &ClipTimeline,
        at: Frame,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        if !self.chase.read_to(clip, self.cursor, &mut self.steps) {
            return;
        }
        let ledger = &mut self.ledger;
        let mut send = |packet| past_the_ledger(ledger, packet, |packet| emit(at, packet));
        let returned =
            self.sent
                .give_back(self.midi1, Keep::MovedIn(self.chase.moved()), &mut send);
        let told = self.chase.tell(self.midi1, &mut self.sent, &mut send);
        self.refused = self.refused.saturating_add(returned.saturating_add(told));
        self.chasing = false;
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
        while let Some(&(beat, packet)) = clip.packets().get(self.cursor) {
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
