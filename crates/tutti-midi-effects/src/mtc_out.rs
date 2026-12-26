//! [`MtcOut`].

use core::ops::Range;

use tutti_midi1::U7;
use tutti_midi1::system::{Common, Message as System, MessageType};
use tutti_music::SmpteFrameRate;
use tutti_timeline::{Locates, Playback, RunCursor, Transport};
use tutti_ump::{Group, Message, Ump, sysex7};
use tutti_units::{Frame, Samples, Seconds};
use tutti_universal_sysex::mtc::{self, TimeCode};
use tutti_universal_sysex::sample_dump::{self, Handshake, HandshakeFlag};
use tutti_universal_sysex::{Addressed, Recipient, Universal, universal};

use crate::step::MIN_STEP;

/// The Quarter Frames of a time code frame (MIDI 1.0 Detailed Specification 4.2.1, "MIDI Time
/// Code").
const QUARTERS: f64 = 4.0;

/// The Quarter Frames of a cycle, which states one time and takes two frames.
const CYCLE: i64 = 8;

/// The Full Messages and the NAK of a window, beside its Quarter Frames.
const EXTRA_MESSAGES: u64 = 8;

/// The part of a time code frame by which a time is read as on a boundary, so that the rounding
/// of a sum of seconds does not move it past.
const ON: f64 = 1e-6;

/// The SysEx7 packets of a Full Message: its eight bytes, six to a packet.
type Full = [Ump; 2];

/// What an [`MtcOut`] could not send. The count saturates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MtcCounts {
    /// Packets the output refused.
    ///
    /// A refused Full Message or NAK is sent again. A refused Quarter Frame is not.
    pub refused: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Stopped,
    Playing {
        /// The number of the next Quarter Frame, counted from `00:00:00:00`; `None` for the
        /// first cycle boundary there is.
        next: Option<i64>,
        /// The time, in time code frames, of the frame after the last one processed.
        expected: f64,
    },
}

/// Sends the song's time to other devices as MIDI Time Code, so that they play or record in step.
///
/// *Time code* counts hours, minutes, seconds and frames of film or video. It goes out as Quarter
/// Frame messages (a quarter of a time code frame each) and Full Messages (a whole position at
/// once). The rules are those of the MIDI 1.0 Detailed Specification 4.2.1, "MIDI Time Code",
/// RP-004 and RP-008. The messages are UMP System Common and System Exclusive.
///
/// Give [`process`](Self::process) the spans of frames in order, each with the transport in force
/// for it. The effect keeps nothing of the frames.
///
/// # The time sent
///
/// The time code of a song position is the time code at beat 0, the `origin`, plus the seconds the
/// tempo map takes from beat 0 to the position. `origin` gives the frame rate too: 24, 25, 29.97
/// drop or 30 frames a second. Nothing else defines the time sent.
///
/// 29.97 drop counts its frames at 30000/1001 a second, and its labels skip frames 0 and 1 of each
/// minute but every tenth. Past 24 hours the time code wraps to `00:00:00:00`.
///
/// Before `00:00:00:00`, where a position before beat 0 may be when `origin` is small, nothing is
/// sent. Quarter Frames begin at zero.
///
/// # Quarter Frames
///
/// They go out while the transport plays, each on the first audio frame at or after its quarter of
/// a time code frame. F1 0X is on the boundary of the frame it states (RP-004 p.3). A cycle starts
/// only an even number of frames after `00:00:00:00`, so the frame it states is even at 24 and 30
/// frames (p.4).
///
/// # What a change sends
///
/// - Play sends a Full Message of the position, unless the receivers were last left there, and
///   Quarter Frames from the next cycle boundary. A play before the NAK of a stop has gone drops
///   that NAK: to the receivers, time never stopped.
/// - Stop ends the Quarter Frames at once, part way through a cycle if need be: a finished cycle
///   would state time that never played (p.3). A NAK follows, "tape has stopped" (p.4). A Full
///   Message follows the NAK when the stop moved the position.
/// - A seek while stopped sends a Full Message of the new position once the transport shows it
///   (pp.3 and 5). Nothing else is sent while stopped.
/// - A seek or a loop wrap while playing sends a Full Message on the frame of the jump, and Quarter
///   Frames from the next cycle boundary.
/// - A new tempo map that moves the time of the position by more than one time code frame counts as
///   a seek. A smaller move shifts the Quarter Frames with it, and none goes twice.
///
/// The NAK is `F0 7E 7F 7E 00 F7`: the Universal Non-Real Time handshake (M1 p.36), to all devices,
/// with packet number 0. RP-004 asks for "a NAK" and gives no bytes, so this is our reading. A
/// device in the middle of a Sample Dump could read it as a request to send packet 0 again.
///
/// # Following an outside source
///
/// Do not send time code from a transport that follows an outside source. Its tempo map is the
/// song's at another speed, so its seconds are not the song's seconds. To pass time code on, pass
/// on what you receive.
///
/// # Examples
///
/// A Full Message of two packets, then a Quarter Frame every 480 frames:
///
/// ```
/// use tutti_midi_effects::MtcOut;
/// use tutti_midi_effects::tutti_universal_sysex::mtc::{Labels, Rate, TimeCode};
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
/// let labels = Labels { hours: 1, minutes: 0, seconds: 0, frames: 0 };
/// let origin = TimeCode::new(Rate::Fps25, labels).unwrap();
/// let mut mtc = MtcOut::new(Group::MIN, origin);
/// let mut frames = Vec::new();
/// mtc.process(&transport, Frame::ZERO..Frame::new(1_000), |at, _| {
///     frames.push(at.get());
///     true
/// });
/// assert_eq!(frames, [0, 0, 0, 480, 960]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct MtcOut {
    group: Group,
    rate: mtc::Rate,
    /// The frames from `00:00:00:00` to the time code at beat 0.
    origin: f64,
    /// Where the transport jumps, span after span.
    jumps: RunCursor,
    state: State,
    /// The count of locates of the transport last processed.
    locates: Option<Locates>,
    /// The frame the receivers were last told of by a Full Message, or left at by a stop.
    told: Option<i64>,
    /// The second packet of a Full Message whose first went: nothing may come before it.
    tail: Option<Ump>,
    /// A NAK to send.
    nak_due: bool,
    /// A Full Message to send, none of it sent. A newer one takes its place.
    full: Option<Full>,
    /// A Quarter Frame went since the last NAK.
    running: bool,
    counts: MtcCounts,
}

impl MtcOut {
    /// Returns a sender on `group` of time code that reads `origin` at beat 0, at the rate of
    /// `origin`.
    ///
    /// See [`MtcOut`] for an example.
    #[must_use]
    pub fn new(group: Group, origin: TimeCode) -> Self {
        Self {
            group,
            rate: origin.rate(),
            origin: origin.timecode().frame_count() as f64,
            jumps: RunCursor::default(),
            state: State::Stopped,
            locates: None,
            told: None,
            tail: None,
            nak_due: false,
            full: None,
            running: false,
            counts: MtcCounts::default(),
        }
    }

    /// Returns the room an output needs for what [`process`](Self::process) gives over a window
    /// of `frames`.
    ///
    /// That is one Quarter Frame each [`MIN_STEP`] frames, and eight messages for Full Messages
    /// and the NAK. A message past the room you make is refused and counted
    /// ([`MtcCounts::refused`]).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::MtcOut;
    /// use tutti_units::Samples;
    ///
    /// assert_eq!(MtcOut::max_output(Samples::new(6_400)), 100 + 8);
    /// ```
    #[must_use]
    pub fn max_output(frames: Samples) -> usize {
        let quarters = (frames.get() as u64).div_ceil(MIN_STEP);
        usize::try_from(quarters.saturating_add(EXTRA_MESSAGES)).unwrap_or(usize::MAX)
    }

    /// Returns the most messages [`final_messages`](Self::final_messages) gives: the rest of a
    /// Full Message and the NAK.
    #[must_use]
    pub const fn max_releases() -> usize {
        2
    }

    /// Returns what was not sent so far.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_midi_effects::MtcOut;
    /// # use tutti_midi_effects::tutti_universal_sysex::mtc::{Labels, Rate, TimeCode};
    /// # use tutti_ump::Group;
    /// # let labels = Labels { hours: 0, minutes: 0, seconds: 0, frames: 0 };
    /// # let origin = TimeCode::new(Rate::Fps30, labels).unwrap();
    /// # use tutti_midi_effects::tutti_timeline::{Playback, Transport};
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
    /// // `transport` plays at 120 beats a minute from beat 0, at 48 kHz.
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
    /// # let transport = Transport::new(tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512))
    /// #     .with_playback(playing)?;
    ///
    /// let mut mtc = MtcOut::new(Group::MIN, origin);
    /// mtc.process(&transport, Frame::ZERO..Frame::new(64), |_, _| false);
    /// assert!(mtc.counts().refused > 0);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn counts(&self) -> MtcCounts {
        self.counts
    }

    /// Gives `emit` what ends what the receivers were told, and changes nothing.
    ///
    /// That is the rest of a Full Message part way sent, and the NAK while they were told that time
    /// runs or one is still to be sent. It is for a receiver that goes away, or a sender that does.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::MtcOut;
    /// use tutti_midi_effects::tutti_universal_sysex::mtc::{Labels, Rate, TimeCode};
    /// use tutti_ump::Group;
    ///
    /// let labels = Labels { hours: 0, minutes: 0, seconds: 0, frames: 0 };
    /// let origin = TimeCode::new(Rate::Fps30, labels).unwrap();
    /// let mut ends = 0;
    /// MtcOut::new(Group::MIN, origin).final_messages(|_| ends += 1);
    /// assert_eq!(ends, 0); // the receivers were told nothing
    /// ```
    pub fn final_messages(&self, mut emit: impl FnMut(Ump)) {
        if let Some(tail) = self.tail {
            emit(tail);
        }
        if (self.running || self.nak_due)
            && let Some(nak) = self.nak()
        {
            emit(nak);
        }
    }

    /// Returns whether nothing is to be sent until `transport` changes.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::MtcOut;
    /// use tutti_midi_effects::tutti_universal_sysex::mtc::{Labels, Rate, TimeCode};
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
    /// let labels = Labels { hours: 0, minutes: 0, seconds: 0, frames: 0 };
    /// let origin = TimeCode::new(Rate::Fps30, labels).unwrap();
    /// assert!(!MtcOut::new(Group::MIN, origin).is_idle(&transport)); // it is playing
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn is_idle(&self, transport: &Transport) -> bool {
        matches!(transport.playback(), Playback::Stopped { .. })
            && self.state == State::Stopped
            && !self.running
            && !self.nak_due
            && self.tail.is_none()
            && self.full.is_none()
    }

    /// Stops, for a sender that has no transport to follow for now.
    ///
    /// What a stop sends goes out, and the next [`process`](Self::process) that plays says anew
    /// where the song is. Call it again for each span without a transport, so that what was refused
    /// goes.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::MtcOut;
    /// use tutti_midi_effects::tutti_universal_sysex::mtc::{Labels, Rate, TimeCode};
    /// use tutti_ump::Group;
    /// use tutti_units::Frame;
    ///
    /// let labels = Labels { hours: 0, minutes: 0, seconds: 0, frames: 0 };
    /// let origin = TimeCode::new(Rate::Fps30, labels).unwrap();
    /// let mut mtc = MtcOut::new(Group::MIN, origin);
    /// let mut sent = 0;
    /// mtc.halt(Frame::ZERO, |_, _| {
    ///     sent += 1;
    ///     true
    /// });
    /// assert_eq!(sent, 0); // nothing was running
    /// ```
    pub fn halt(&mut self, at: Frame, mut emit: impl FnMut(Frame, Ump) -> bool) {
        self.stop();
        self.locates = None;
        self.told = None;
        self.full = None;
        self.flush(at, &mut emit);
    }

    /// Gives `emit` the messages of the frames of `span` under `transport`, in the order of their
    /// frames.
    ///
    /// `emit` returns whether it took the packet.
    ///
    /// See [`MtcOut`] for an example.
    pub fn process(
        &mut self,
        transport: &Transport,
        span: Range<Frame>,
        mut emit: impl FnMut(Frame, Ump) -> bool,
    ) {
        let locates = transport.locates();
        let located = self
            .locates
            .replace(locates)
            .is_some_and(|seen| seen != locates);
        match transport.playback() {
            Playback::Stopped { beat } => {
                let time = self.time(transport.tempo_map().seconds_at(beat));
                let was_playing = self.state != State::Stopped;
                self.stop();
                if located {
                    self.locate(time);
                } else if was_playing {
                    self.told = frame_of(time);
                }
                self.flush(span.start, &mut emit);
            }
            Playback::Playing { .. } => self.play(transport, span, &mut emit),
        }
    }

    fn play(
        &mut self,
        transport: &Transport,
        span: Range<Frame>,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        if self.state == State::Stopped && self.nak_due {
            // The receivers were not told of the stop: to them time still runs.
            self.nak_due = false;
            self.running = true;
        }
        let ratio = frames_per_second(self.rate);
        for run in self.jumps.runs(transport, span) {
            let frames = run.frames();
            let (start, end) = (frames.start.get(), frames.end.get());
            let time = self.time(run.seconds_at(frames.start));
            let step = run.seconds_per_frame().get() * ratio;
            let mut next = match self.state {
                State::Stopped => {
                    if frame_of(time) != self.told {
                        self.locate(time);
                    }
                    None
                }
                State::Playing { next, expected } => {
                    if run.jumped() || (time - expected).abs() > 1.0 + ON {
                        self.locate(time);
                        None
                    } else {
                        next
                    }
                }
            };
            if self.flush(frames.start, emit) && step > 0.0 {
                // Each pass is one Quarter Frame on, and they are frames apart.
                let mut quarter = next.unwrap_or_else(|| boundary(time));
                loop {
                    let after = (quarter as f64 / QUARTERS - time) / step;
                    // The first frame at or after it: the cast truncates, and a time a
                    // millionth of a frame past one is on it.
                    let whole = after.max(0.0) as u64;
                    let at =
                        start.saturating_add(whole + u64::from(whole as f64 + ON < after.max(0.0)));
                    if at >= end {
                        break;
                    }
                    self.quarter(Frame::new(at), quarter, emit);
                    quarter += 1;
                }
                next = Some(quarter);
            } else {
                // What goes late starts on a boundary again.
                next = None;
            }
            self.state = State::Playing {
                next,
                expected: time + step * end.saturating_sub(start) as f64,
            };
        }
    }

    /// The time code frames from `00:00:00:00` to the position `seconds` after beat 0.
    fn time(&self, seconds: Seconds) -> f64 {
        self.origin + seconds.get() * frames_per_second(self.rate)
    }

    fn stop(&mut self) {
        self.state = State::Stopped;
        if self.running {
            self.running = false;
            self.nak_due = true;
        }
    }

    /// Makes the Full Message of `time` the one to send; none before `00:00:00:00`.
    fn locate(&mut self, time: f64) {
        self.told = frame_of(time);
        self.full = self.told.and_then(|frame| self.full_message(frame));
    }

    /// Sends what is to be sent ahead of any Quarter Frame, and returns whether all of it went.
    fn flush(&mut self, at: Frame, emit: &mut dyn FnMut(Frame, Ump) -> bool) -> bool {
        if let Some(tail) = self.tail {
            if !self.send(at, tail, emit) {
                return false;
            }
            self.tail = None;
        }
        if self.nak_due {
            if let Some(nak) = self.nak()
                && !self.send(at, nak, emit)
            {
                return false;
            }
            self.nak_due = false;
        }
        if let Some([head, tail]) = self.full {
            if !self.send(at, head, emit) {
                return false;
            }
            self.full = None;
            if !self.send(at, tail, emit) {
                self.tail = Some(tail);
                return false;
            }
        }
        true
    }

    /// The Quarter Frame numbered `quarter`, 0 or more.
    fn quarter(&mut self, at: Frame, quarter: i64, emit: &mut dyn FnMut(Frame, Ump) -> bool) {
        let piece = quarter.rem_euclid(CYCLE);
        let cycle = self
            .time_code((quarter - piece) / QUARTERS as i64)
            .quarter_frames();
        let piece = MessageType::masked(piece as u8);
        let message = System::Common(Common::QuarterFrame(cycle.frame(piece)));
        if self.send(at, Ump::from(Message::System(self.group, message)), emit) {
            self.running = true;
        }
    }

    /// The time code `frame` frames after `00:00:00:00`, 0 or more; its hours wrap at 24.
    fn time_code(&self, frame: i64) -> TimeCode {
        TimeCode::from_frame_count(frame.unsigned_abs(), self.rate)
    }

    /// The packets of the Full Message of `frame`, to all devices.
    fn full_message(&self, frame: i64) -> Option<Full> {
        let message = mtc::Message::FullMessage(self.time_code(frame));
        let message = universal::RealTime::MidiTimeCode(message);
        let mut packets = self.packets(Universal::RealTime(message));
        Some([packets.next()?, packets.next()?])
    }

    /// The NAK, one packet: its payload is four bytes.
    fn nak(&self) -> Option<Ump> {
        let handshake = Handshake {
            flag: HandshakeFlag::Nak,
            packet: U7::MIN,
        };
        let message = sample_dump::Message::Handshake(handshake);
        let message = universal::NonRealTime::SampleDump(message);
        self.packets(Universal::NonRealTime(message)).next()
    }

    /// The SysEx7 packets of `message` to all devices.
    fn packets(&self, message: Universal) -> impl Iterator<Item = Ump> {
        let message = Addressed {
            device_id: Recipient::AllCall,
            message,
        };
        let payload = message.payload();
        let mut packets = [None; 3];
        let read = sysex7::Payload::from(payload.as_slice());
        for (place, packet) in packets
            .iter_mut()
            .zip(sysex7::Packets::from_payload(self.group, read))
        {
            *place = Some(packet);
        }
        packets.into_iter().flatten()
    }

    fn send(&mut self, at: Frame, packet: Ump, emit: &mut dyn FnMut(Frame, Ump) -> bool) -> bool {
        let taken = emit(at, packet);
        if !taken {
            self.counts.refused = self.counts.refused.saturating_add(1);
        }
        taken
    }
}

/// The time code frames of a second.
fn frames_per_second(rate: mtc::Rate) -> f64 {
    let (frames, seconds) = SmpteFrameRate::from(rate).ratio();
    frames as f64 / seconds as f64
}

/// The frame `time` is in, or `None` before `00:00:00:00`.
fn frame_of(time: f64) -> Option<i64> {
    let time = time + ON;
    // The cast truncates, which is the floor of a number of 0 or more.
    (time >= 0.0).then_some(time as i64)
}

/// The first Quarter Frame at or after `time` that starts a cycle, `00:00:00:00` at the
/// earliest.
fn boundary(time: f64) -> i64 {
    let quarters = (time - ON).max(0.0) * QUARTERS;
    let whole = quarters as i64;
    let first = whole + i64::from((whole as f64) < quarters);
    (first + CYCLE - 1) / CYCLE * CYCLE
}
