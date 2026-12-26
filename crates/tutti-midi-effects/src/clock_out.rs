//! [`ClockOut`].

use core::ops::Range;

use tutti_midi1::system::{Common, Message as System, RealTime};
use tutti_timeline::{Playback, Run, RunCursor, Transport};
use tutti_ump::{Group, Message, Ump};
use tutti_units::{Beat, Frame, Samples};

use crate::step::MIN_STEP;

/// The Timing Clocks of a quarter note (MIDI 1.0 Detailed Specification 4.2.1, "System Real Time
/// Messages").
const PER_BEAT: f64 = System::TIMING_CLOCKS_PER_QUARTER_NOTE as f64;

/// [`PER_BEAT`] as a count.
const PER_QUARTER: i64 = System::TIMING_CLOCKS_PER_QUARTER_NOTE as i64;

/// The Timing Clocks of one MIDI beat, a sixteenth note (the same, "Song Position Pointer").
const PER_MIDI_BEAT: i64 = 6;

/// The messages of a jump and of a start, beside the Clocks of a window.
const EXTRA_MESSAGES: u64 = 8;

/// What a [`ClockOut`] could not send. Both counts saturate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClockCounts {
    /// Messages the output refused.
    ///
    /// A refused Stop, Start, Continue or Song Position Pointer is sent again. A refused Timing
    /// Clock is not: the receivers are told the place on the next quarter note.
    pub refused: u64,
    /// Starts of playback past the last position a Song Position Pointer names (16 383 sixteenths).
    ///
    /// Nothing is sent until the next jump or stop.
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

/// Sends the song's position to other devices as MIDI Beat Clock, so that they play in time.
///
/// *Beat Clock* is a tick 24 times each quarter note, with Start, Stop, Continue and Song Position
/// Pointer (where in the song). These are the System Real Time and System Common messages of MIDI
/// 1.0 (Detailed Specification 4.2.1), which a UMP carries as they are (M2-104 section 7.6).
///
/// Give [`process`](Self::process) the spans of frames in order, each with the transport in force
/// for it. The effect keeps nothing of the frames.
///
/// # Ticks
///
/// While the transport plays, a Timing Clock goes out on the frame of each 24th of a beat of the
/// song. They are counted from beat 0 whatever the meter, as [`Transport::next_frame_at`] gives
/// them, so they follow tempo changes and loop wraps. None is sent while the transport is stopped.
///
/// # What a change sends
///
/// - Play from a position sends a Song Position Pointer and a Continue. At beat 0 or before it, it
///   sends a Start alone, since "The Start message (FAH), is treated by MIDI as if it were a
///   command comprised of a Song Position Pointer value of 0 plus a continue message".
/// - A position between sixteenths has no pointer: the pointer names the next sixteenth, and the
///   Clocks start when playback reaches it, so a receiver stays in phase. A receiver does not move
///   before the first Clock after a Start or Continue (p.30).
/// - The first Clock after a Start or Continue is at least 1 ms after it, as the specification
///   recommends (p.30). On a position, that one Clock is late by up to 1 ms.
/// - A seek or a loop wrap sends Stop on the frame of the jump, then does as play does. A Song
///   Position Pointer "may only be sent when the system is not playing" (p.29).
/// - Stop sends Stop.
///
/// Before beat 0 the Start goes out at once, and the Clocks from beat 0.
///
/// # The receivers' count
///
/// A receiver follows the song by counting Clocks from the place it was last pointed at. So a Clock
/// it does not get leaves it behind for good.
///
/// Where its count is not the song's, the Clocks go on with the song. On the next line of a quarter
/// note the effect sends Stop, a Song Position Pointer that names that line, and a Continue. The
/// Clock of the line then follows 1 ms late, as the first after any Continue (p.30). So a receiver
/// that is off is set right within a beat, and is told no more than once a beat, as under a dragged
/// tempo.
///
/// The count is off after:
///
/// - A line's Clock that did not go out: frames passed over (a span that starts past the end of the
///   last one, as where a graph's latency grows), a new tempo that moves the song on, or a Clock
///   the output refused.
/// - A move back of more than a quarter note with no jump, as of a new tempo. A shorter one is
///   waited out: no Clock goes out until the song is where the receivers are, and nothing else is
///   sent.
///
/// A seek, a loop wrap, a stop and a play point the receivers anew.
///
/// # Examples
///
/// A playing transport sends Start, then ticks:
///
/// ```
/// use tutti_midi_effects::ClockOut;
/// use tutti_ump::Group;
/// # use tutti_midi_effects::tutti_timeline::{Playback, Transport};
/// # use tutti_tempo::TempoMap;
/// # use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
/// // `transport` plays at 120 beats a minute from beat 0, at 48 kHz.
/// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// # let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
/// # let transport = Transport::new(tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512))
/// #     .with_playback(playing)?;
///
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
    /// The number the receivers take the next Clock they get as: less than `next` where one did
    /// not reach them.
    counted: i64,
    /// The first frame a Clock may go out on.
    earliest: u64,
    /// A Clock of a line that falls before `earliest`, to go out on this frame.
    delayed: Option<u64>,
    /// A Stop the output refused.
    stop_due: bool,
    counts: ClockCounts,
}

impl ClockOut {
    /// Returns a clock that sends on `group`.
    /// # Examples
    ///
    /// ```
    /// # use tutti_midi_effects::ClockOut;
    /// # use tutti_ump::Group;
    /// # use tutti_midi_effects::tutti_timeline::{Playback, Transport};
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
    /// // `transport` plays at 120 beats a minute from beat 0, at 48 kHz.
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
    /// # let transport = Transport::new(tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512))
    /// #     .with_playback(playing)?;
    ///
    /// let mut clock = ClockOut::new(Group::new(2).unwrap());
    /// let mut groups = Vec::new();
    /// clock.process(&transport, Frame::ZERO..Frame::new(64), |_, packet| {
    ///     groups.push(packet.words()[0] >> 24 & 0xF);
    ///     true
    /// });
    /// assert!(groups.iter().all(|&group| group == 2));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn new(group: Group) -> Self {
        Self {
            group,
            jumps: RunCursor::default(),
            state: State::Stopped,
            next: 0,
            counted: 0,
            earliest: 0,
            delayed: None,
            stop_due: false,
            counts: ClockCounts::default(),
        }
    }

    /// Returns the room an output needs for what [`process`](Self::process) gives over a window
    /// of `frames`.
    ///
    /// That is one Timing Clock each [`MIN_STEP`] frames, enough for tempos up to 1875 beats a
    /// minute at 48 kHz, and eight messages for jumps and starts. A message past the room you
    /// make is refused and counted ([`ClockCounts::refused`]).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::ClockOut;
    /// use tutti_units::Samples;
    ///
    /// assert_eq!(ClockOut::max_output(Samples::new(6_400)), 100 + 8);
    /// ```
    #[must_use]
    pub fn max_output(frames: Samples) -> usize {
        let clocks = (frames.get() as u64).div_ceil(MIN_STEP);
        usize::try_from(clocks.saturating_add(EXTRA_MESSAGES)).unwrap_or(usize::MAX)
    }

    /// Returns the most messages [`final_stop`](Self::final_stop) gives.
    #[must_use]
    pub const fn max_releases() -> usize {
        1
    }

    /// Returns what was not sent so far.
    ///
    /// # Examples
    ///
    /// A refused message is counted:
    ///
    /// ```
    /// # use tutti_midi_effects::ClockOut;
    /// # use tutti_ump::Group;
    /// # use tutti_midi_effects::tutti_timeline::{Playback, Transport};
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
    /// // `transport` plays at 120 beats a minute from beat 0, at 48 kHz.
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
    /// # let transport = Transport::new(tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512))
    /// #     .with_playback(playing)?;
    ///
    /// let mut clock = ClockOut::new(Group::MIN);
    /// clock.process(&transport, Frame::ZERO..Frame::new(64), |_, _| false);
    /// assert!(clock.counts().refused > 0);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn counts(&self) -> ClockCounts {
        self.counts
    }

    /// Returns the Stop that ends what the receivers were told, if there is one.
    ///
    /// It is `Some` while they were told to play, a Stop that the output refused included. Nothing
    /// changes: it is for a receiver that goes away, or a sender that does.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_midi_effects::ClockOut;
    /// # use tutti_ump::Group;
    /// # use tutti_midi_effects::tutti_timeline::{Playback, Transport};
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
    /// // `transport` plays at 120 beats a minute from beat 0, at 48 kHz.
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
    /// # let transport = Transport::new(tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512))
    /// #     .with_playback(playing)?;
    ///
    /// let mut clock = ClockOut::new(Group::MIN);
    /// assert_eq!(clock.final_stop(), None); // the receivers were told nothing
    /// clock.process(&transport, Frame::ZERO..Frame::new(64), |_, _| true);
    /// assert!(clock.final_stop().is_some()); // they were told to play
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn final_stop(&self) -> Option<Ump> {
        (self.state == State::Rolling || self.stop_due).then(|| {
            Ump::from(Message::System(
                self.group,
                System::RealTime(RealTime::Stop),
            ))
        })
    }

    /// Returns whether nothing is to be sent until `transport` changes.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::ClockOut;
    /// use tutti_ump::Group;
    /// # use tutti_midi_effects::tutti_timeline::{Playback, Transport};
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
    /// // `transport` plays at 120 beats a minute from beat 0, at 48 kHz.
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
    /// # let transport = Transport::new(tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512))
    /// #     .with_playback(playing)?;
    ///
    /// assert!(!ClockOut::new(Group::MIN).is_idle(&transport)); // it is playing
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn is_idle(&self, transport: &Transport) -> bool {
        matches!(transport.playback(), Playback::Stopped { .. })
            && self.state != State::Rolling
            && !self.stop_due
    }

    /// Gives `emit` the messages of the frames of `span` under `transport`, in the order of their
    /// frames.
    ///
    /// `emit` returns whether it took the packet. A call takes at most a number of steps of the
    /// order of the frames of the span.
    ///
    /// See [`ClockOut`] for an example.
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
            self.counted = self.next;
            let millisecond = (transport.sample_rate().get() / 1_000.0 + 0.999) as u64;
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
            self.clock(at.max(span.start), emit);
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
            let first = (whole + i64::from((whole as f64) <= passed)).max(0);
            // With the count off, or the song too far back to wait for, the Clocks go with the
            // song until the receivers are pointed at it.
            if first < self.next && (self.counted != self.next || self.next - first > PER_QUARTER) {
                self.next = first;
            }
            let number = self.next.max(first);
            let beat = Beat::new(number as f64 / PER_BEAT);
            let line = if beat.get() <= position {
                Some(Frame::new(from))
            } else {
                transport.next_frame_at(beat, Frame::new(from))
            };
            let Some(line) = line.filter(|line| line.get() < span.end) else {
                break;
            };
            if number % PER_QUARTER == 0 && self.counted != number {
                self.stop(line.get(), emit);
                if !self.stop_due {
                    self.locate(transport, line.get(), emit);
                }
                if self.state != State::Rolling {
                    return;
                }
                // The Clock of this line is the first after the Continue.
                from = line.get();
                continue;
            }
            self.next = number + 1;
            from = line.get() + 1;
            let at = line.get().max(self.earliest);
            if at >= span.end {
                self.delayed = Some(at);
                return;
            }
            self.clock(at, emit);
        }
    }

    /// Sends a Timing Clock, which the receivers count where the output takes it.
    fn clock(&mut self, at: u64, emit: &mut dyn FnMut(Frame, Ump) -> bool) {
        if self.send(at, System::RealTime(RealTime::TimingClock), emit) {
            self.counted += 1;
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
