//! [`ClockOut`].

use core::ops::Range;

use tutti_midi1::system::{Common, Message as System, RealTime};
use tutti_timeline::{Playback, Run, RunCursor, Transport};
use tutti_ump::{Group, Message, Ump};
use tutti_units::{Beat, Frame};

/// The Timing Clocks of a quarter note (MIDI 1.0 Detailed Specification 4.2.1, "System Real Time
/// Messages").
const PER_BEAT: f64 = System::TIMING_CLOCKS_PER_QUARTER_NOTE as f64;

/// The Timing Clocks of one MIDI beat, a sixteenth note (the same, "Song Position Pointer").
const PER_MIDI_BEAT: i64 = 6;

/// What a [`ClockOut`] could not send. Both counts saturate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClockCounts {
    /// Messages the output refused. A refused Stop, Start, Continue or Song Position Pointer is
    /// sent again; a refused Timing Clock is not.
    pub refused: u64,
    /// Starts of playback at a position past the last one a Song Position Pointer names (16 383
    /// sixteenths): nothing is sent until the next jump or stop.
    pub unplaced: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// The receivers have been told nothing, or to stop.
    Stopped,
    /// A Start or a Continue is sent.
    Rolling,
    /// Playback is where no Song Position Pointer reaches.
    Unplaced,
}

/// Sends a transport as the System Real Time and System Common messages of MIDI 1.0 (Detailed
/// Specification 4.2.1), which a UMP carries as they are (M2-104 section 7.6, Message Type 1).
///
/// While the transport plays, a Timing Clock goes out on the frame of each 24th of a beat of the
/// song, counted from beat 0 whatever the meter, as [`Transport::next_frame_at`] gives it, so it
/// follows tempo changes and loop wraps. No Clock is sent while the transport is stopped.
///
/// - **Play** from a position sends a Song Position Pointer and a Continue, or a Start alone at
///   beat 0 or before it, since "The Start message (FAH), is treated by MIDI as if it were a
///   command comprised of a Song Position Pointer value of 0 plus a continue message".
/// - **A position between sixteenths** has no pointer: the pointer names the next sixteenth, and
///   the Clocks start when playback reaches it, so a receiver stays in phase. A receiver does not
///   move before the first Clock after a Start or Continue (p.30).
/// - **The first Clock** after a Start or Continue is at least 1 ms after it, as the specification
///   recommends (p.30): on a position, that one Clock is late by up to 1 ms.
/// - **A seek or a loop wrap** sends Stop, then as play does, on the frame of the jump: a Song
///   Position Pointer "may only be sent when the system is not playing" (p.29).
/// - **Stop** sends Stop.
///
/// Before beat 0 the Start goes out at once and the Clocks from beat 0.
///
/// The effect keeps nothing of the frames: give [`process`](Self::process) the spans in order, each
/// with the transport in force for it.
///
/// ```
/// use tutti_midi_effects::ClockOut;
/// use tutti_midi_effects::tutti_timeline::{Playback, Transport};
/// use tutti_tempo::TempoMap;
/// use tutti_ump::Group;
/// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
///
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
/// let transport = Transport::new(tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512))
///     .with_playback(playing)?;
/// let mut clock = ClockOut::new(Group::MIN);
/// let mut frames = Vec::new();
/// clock.process(&transport, Frame::ZERO..Frame::new(2_001), |at, _| {
///     frames.push(at.get());
///     true
/// });
/// // Start, the first Clock 1 ms on, then one every 1 000 frames.
/// assert_eq!(frames, [0, 48, 1_000, 2_000]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct ClockOut {
    group: Group,
    /// Where the transport jumps, span after span.
    jumps: RunCursor,
    state: State,
    /// The number of the next Clock to send, counted from beat 0.
    next: i64,
    /// The first frame a Clock may go out on.
    earliest: u64,
    /// A Clock of a line that falls before `earliest`, to go out on this frame.
    delayed: Option<u64>,
    /// A Stop the output refused.
    stop_due: bool,
    counts: ClockCounts,
}

impl ClockOut {
    /// A clock that sends on `group`.
    #[must_use]
    pub fn new(group: Group) -> Self {
        Self {
            group,
            jumps: RunCursor::default(),
            state: State::Stopped,
            next: 0,
            earliest: 0,
            delayed: None,
            stop_due: false,
            counts: ClockCounts::default(),
        }
    }

    /// What was not sent so far.
    #[must_use]
    pub fn counts(&self) -> ClockCounts {
        self.counts
    }

    /// The Stop that ends what the receivers were told: `Some` while they were told to play, a
    /// Stop the output refused included. It changes nothing: it is for a receiver that goes away,
    /// or a sender that does.
    #[must_use]
    pub fn final_stop(&self) -> Option<Ump> {
        (self.state == State::Rolling || self.stop_due).then(|| {
            Ump::from(Message::System(
                self.group,
                System::RealTime(RealTime::Stop),
            ))
        })
    }

    /// Whether nothing is to be sent until `transport` changes.
    #[must_use]
    pub fn is_idle(&self, transport: &Transport) -> bool {
        matches!(transport.playback(), Playback::Stopped { .. })
            && self.state != State::Rolling
            && !self.stop_due
    }

    /// Gives `emit` the messages of the frames of `span` under `transport`, in the order of their
    /// frames; `emit` answers whether it took the packet. It takes a number of steps of the order
    /// of the frames of the span at the most.
    pub fn process(
        &mut self,
        transport: &Transport,
        span: Range<Frame>,
        mut emit: impl FnMut(Frame, Ump) -> bool,
    ) {
        let (start, end) = (span.start.get(), span.end.get());
        if self.stop_due {
            if !self.send(start, System::RealTime(RealTime::Stop), &mut emit) {
                return;
            }
            self.stop_due = false;
        }
        if matches!(transport.playback(), Playback::Stopped { .. }) {
            self.stop(start, &mut emit);
            return;
        }
        let mut jumps = self
            .jumps
            .runs(transport, span)
            .filter(Run::jumped)
            .map(|run| run.frames().start.get())
            .peekable();
        if self.state == State::Stopped {
            // A jump on the first frame is where playback starts from.
            while jumps.next_if(|&at| at <= start).is_some() {}
            self.locate(transport, start, &mut emit);
        }
        let mut from = start;
        loop {
            let jump = jumps.next();
            let to = jump.unwrap_or(end).clamp(from, end);
            self.clocks(transport, from..to, &mut emit);
            let Some(at) = jump else { break };
            self.stop(at, &mut emit);
            if !self.stop_due {
                self.locate(transport, at, &mut emit);
            }
            from = at;
        }
    }

    /// Tells the receivers to stop, if they were told to play.
    fn stop(&mut self, at: u64, emit: &mut dyn FnMut(Frame, Ump) -> bool) {
        if self.state == State::Rolling {
            self.stop_due = !self.send(at, System::RealTime(RealTime::Stop), emit);
        }
        self.state = State::Stopped;
        self.delayed = None;
    }

    /// Tells the receivers, which are stopped, to play from where the transport is at `at`.
    fn locate(&mut self, transport: &Transport, at: u64, emit: &mut dyn FnMut(Frame, Ump) -> bool) {
        let beat = transport.position_at(Frame::new(at)).beat.get();
        // A position less than a frame past a sixteenth is on it.
        let frame = transport
            .frames_per_beat_at(Frame::new(at))
            .map_or(0.0, |fpb| 1.0 / fpb.get());
        let midi_beats = (beat - frame) * PER_BEAT / PER_MIDI_BEAT as f64;
        // The cast truncates toward zero, which is the ceiling of a negative number.
        let whole = midi_beats as i64;
        let next = (whole + i64::from((whole as f64) < midi_beats - 1e-9)).max(0);
        let place = Beat::new(next as f64 * PER_MIDI_BEAT as f64 / PER_BEAT);
        let Some(pointer) = System::song_position(place) else {
            self.state = State::Unplaced;
            self.counts.unplaced = self.counts.unplaced.saturating_add(1);
            return;
        };
        let told = if next == 0 {
            self.send(at, System::RealTime(RealTime::Start), emit)
        } else {
            self.send(
                at,
                System::Common(Common::SongPositionPointer(pointer)),
                emit,
            ) && self.send(at, System::RealTime(RealTime::Continue), emit)
        };
        // A refused one leaves the receivers stopped, and the next span tries again.
        if told {
            self.state = State::Rolling;
            self.next = next * PER_MIDI_BEAT;
            let millisecond = (transport.rate().get() / 1_000.0 + 0.999) as u64;
            self.earliest = at.saturating_add(millisecond);
        }
    }

    /// The Timing Clocks of `span`.
    fn clocks(
        &mut self,
        transport: &Transport,
        span: Range<u64>,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        if self.state != State::Rolling {
            return;
        }
        if let Some(at) = self.delayed {
            if at >= span.end {
                return;
            }
            self.delayed = None;
            self.send(
                at.max(span.start),
                System::RealTime(RealTime::TimingClock),
                emit,
            );
        }
        let mut from = span.start;
        // Each pass goes at least one frame on.
        while from < span.end {
            let position = transport.position_at(Frame::new(from)).beat.get();
            // A Clock less than a frame behind the position is on this frame.
            let frame = transport
                .frames_per_beat_at(Frame::new(from))
                .map_or(0.0, |fpb| 1.0 / fpb.get());
            let passed = (position - frame * (1.0 - 1e-6)) * PER_BEAT;
            // The first Clock past that: the cast truncates toward zero.
            let whole = passed as i64;
            let number = self.next.max(whole + i64::from((whole as f64) <= passed));
            let beat = Beat::new(number as f64 / PER_BEAT);
            let line = if beat.get() <= position {
                Some(Frame::new(from))
            } else {
                transport.next_frame_at(beat, Frame::new(from))
            };
            let Some(line) = line.filter(|line| line.get() < span.end) else {
                break;
            };
            self.next = number + 1;
            from = line.get() + 1;
            let at = line.get().max(self.earliest);
            if at >= span.end {
                self.delayed = Some(at);
                return;
            }
            self.send(at, System::RealTime(RealTime::TimingClock), emit);
        }
    }

    fn send(&mut self, at: u64, message: System, emit: &mut dyn FnMut(Frame, Ump) -> bool) -> bool {
        let taken = emit(
            Frame::new(at),
            Ump::from(Message::System(self.group, message)),
        );
        if !taken {
            self.counts.refused = self.counts.refused.saturating_add(1);
        }
        taken
    }
}
