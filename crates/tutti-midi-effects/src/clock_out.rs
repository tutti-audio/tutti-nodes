//! [`ClockOut`].

use core::ops::Range;

use tutti_midi1::FrameClock;
use tutti_midi1::clock::Sequence;
use tutti_midi1::system::Message as System;
use tutti_timeline::{Playback, Run, RunCursor, Transport};
use tutti_ump::{Group, Message, Ump};
use tutti_units::{BeatDuration, Frame, Losses, Samples};

use crate::step::MIN_STEP;

/// The messages of a jump and of a start, beside the Clocks of a window.
const EXTRA_MESSAGES: u64 = 8;

/// What a [`ClockOut`] could not send. Both only grow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClockCounts {
    /// Messages the output refused.
    ///
    /// A refused Stop, Start, Continue or Song Position Pointer is sent again. A refused Timing
    /// Clock is not: the receivers are told the place on the next quarter note.
    pub refused: Losses,
    /// Starts of playback past the last position a Song Position Pointer names (16 383 sixteenths).
    ///
    /// Nothing is sent until the next jump or stop.
    pub unplaced: Losses,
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
    /// What the receivers have been told, and where they stand in the song.
    sequence: Sequence,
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
            sequence: Sequence::new(),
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
    /// assert!(clock.counts().refused.total() > 0);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn counts(&self) -> ClockCounts {
        ClockCounts {
            refused: self.sequence.refused(),
            unplaced: self.sequence.unplaced(),
        }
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
        let stop = self.sequence.final_stop()?;
        Some(Ump::from(Message::System(self.group, stop)))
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
            && self.sequence.final_stop().is_none()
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
        let group = self.group;
        let mut out = Output {
            group,
            emit: &mut emit,
        };
        if !self.sequence.flush(out.on_frame(start)) {
            return;
        }
        if matches!(transport.playback(), Playback::Stopped { .. }) {
            self.sequence.stop(out.on_frame(start));
            return;
        }
        let mut jumps = self
            .jumps
            .runs(transport, span)
            .filter(Run::jumped)
            .map(|run| run.frames().start.get())
            .peekable();
        if !self.sequence.is_playing() {
            // A jump on the first frame is where playback starts from.
            while jumps.next_if(|&at| at <= start).is_some() {}
            play(&mut self.sequence, transport, start, out.on_frame(start));
        }
        let mut from = start;
        loop {
            let jump = jumps.next();
            let to = jump.unwrap_or(end).clamp(from, end);
            clocks(&mut self.sequence, transport, from..to, &mut out);
            let Some(at) = jump else { break };
            play(&mut self.sequence, transport, at, out.on_frame(at));
            from = at;
        }
    }
}

/// The output of a span, which takes what the sequence says as a packet of `group`.
struct Output<'a> {
    group: Group,
    emit: &'a mut dyn FnMut(Frame, Ump) -> bool,
}

impl Output<'_> {
    /// Returns what takes the messages that go out on `frame`.
    fn on_frame(&mut self, frame: u64) -> impl FnMut(System) -> bool + '_ {
        move |message| {
            (self.emit)(
                Frame::new(frame),
                Ump::from(Message::System(self.group, message)),
            )
        }
    }
}

/// Tells the receivers to play from where the transport is at frame `at`.
fn play(sequence: &mut Sequence, transport: &Transport, at: u64, emit: impl FnMut(System) -> bool) {
    let position = transport.position_at(Frame::new(at)).beat;
    // A refusal is counted, and leaves the receivers stopped: the next span tries again.
    let _ = sequence.play(
        position,
        frame_step(transport, at),
        frames(transport).instant(Frame::new(at)),
        emit,
    );
}

/// The Timing Clocks of `span`.
fn clocks(sequence: &mut Sequence, transport: &Transport, span: Range<u64>, out: &mut Output<'_>) {
    let mut from = span.start;
    // Each pass goes at least one frame on.
    while from < span.end {
        let position = transport.position_at(Frame::new(from)).beat;
        let Some(beat) = sequence.next_clock(position, frame_step(transport, from)) else {
            break;
        };
        let line = if beat <= position {
            Some(Frame::new(from))
        } else {
            transport.next_frame_at(beat, Frame::new(from))
        };
        let Some(line) = line.filter(|line| line.get() < span.end) else {
            break;
        };
        let clock = frames(transport);
        let due = clock.instant(line);
        let now = sequence.earliest_from(due);
        let at = if now > due {
            clock.frame(now).get()
        } else {
            line.get()
        };
        if at >= span.end {
            break;
        }
        sequence.send_clock(beat, now, out.on_frame(at));
        from = line.get() + 1;
    }
}

/// The beats one frame at `at` lasts: the step of the positions a span is read at.
fn frame_step(transport: &Transport, at: u64) -> BeatDuration {
    let beats = transport
        .frames_per_beat_at(Frame::new(at))
        .map_or(0.0, |per_beat| 1.0 / per_beat.get());
    BeatDuration::new(beats)
}

/// The instants of the frames of `transport`'s stream.
fn frames(transport: &Transport) -> FrameClock {
    FrameClock::new(transport.sample_rate())
}
