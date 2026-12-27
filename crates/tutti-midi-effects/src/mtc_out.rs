//! [`MtcOut`].

use core::ops::Range;

use tutti_timeline::{Locates, Playback, RunCursor, Transport};
use tutti_ump::{Group, Ump};
use tutti_units::{Frame, Samples, Seconds};
use tutti_universal_sysex::mtc::{Generator, TimeCode};

use crate::step::MIN_STEP;

/// The Full Messages and the NAK of a window, beside its Quarter Frames.
const EXTRA_MESSAGES: u64 = 8;

/// The part of an audio frame by which a time is read as on it, so that the rounding of a
/// difference of seconds does not move it past.
const ON: f64 = 1e-6;

/// What an [`MtcOut`] could not send. The count saturates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MtcCounts {
    /// Packets the output refused.
    ///
    /// A refused Full Message or NAK is sent again. A refused Quarter Frame is not.
    pub refused: u64,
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
    generator: Generator,
    /// Where the transport jumps, span after span.
    jumps: RunCursor,
    /// The count of locates of the transport last processed.
    locates: Option<Locates>,
}

impl MtcOut {
    /// Returns a sender on `group` of time code that reads `origin` at beat 0, at the rate of
    /// `origin`.
    ///
    /// See [`MtcOut`] for an example.
    #[must_use]
    pub fn new(group: Group, origin: TimeCode) -> Self {
        Self {
            generator: Generator::new(group, origin),
            jumps: RunCursor::default(),
            locates: None,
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
        MtcCounts {
            refused: self.generator.losses().refused,
        }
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
    pub fn final_messages(&self, emit: impl FnMut(Ump)) {
        self.generator.final_packets().for_each(emit);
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
        matches!(transport.playback(), Playback::Stopped { .. }) && self.generator.is_idle()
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
        self.locates = None;
        self.generator.halt();
        self.send(|_| at, &mut emit);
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
                let at = transport.tempo_map().seconds_at(beat);
                if located {
                    self.generator.locate(at);
                } else {
                    self.generator.stop(at);
                }
                self.send(|_| span.start, &mut emit);
            }
            Playback::Playing { .. } => {
                for run in self.jumps.runs(transport, span) {
                    let frames = run.frames();
                    let (start, end) = (frames.start.get(), frames.end.get());
                    let from = run.seconds_at(frames.start);
                    let step = run.seconds_per_frame();
                    if run.jumped() {
                        self.generator.jump(from);
                    }
                    // To the last frame of the run, which the next run goes on from.
                    let last = end.saturating_sub(start).saturating_sub(1) as f64;
                    self.generator.play(from, from + step * last);
                    let frame_of = |due: Seconds| {
                        let after = ((due - from).get() / step.get()).max(0.0);
                        // The first frame at or after it: the cast truncates.
                        let whole = after as u64;
                        let up = u64::from(whole as f64 + ON < after);
                        Frame::new(start.saturating_add(whole + up))
                    };
                    self.send(frame_of, &mut emit);
                }
            }
        }
    }

    /// Gives `emit` what the generator has to send, each packet on the frame of its time.
    fn send(
        &mut self,
        frame_of: impl Fn(Seconds) -> Frame,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        while let Some(due) = self.generator.poll() {
            if !emit(frame_of(due.at), due.packet) {
                self.generator.put_back(due);
            }
        }
    }
}
