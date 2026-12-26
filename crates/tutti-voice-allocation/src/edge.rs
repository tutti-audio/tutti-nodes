//! Reading packets for an instrument: which are its own, and the time of a frame.

use tutti_midi1::active_sensing::Monitor;
use tutti_midi1::channel_voice;
use tutti_midi1::system::{self, RealTime};
use tutti_midi1::{Instant, MidiChannel};
use tutti_ump::midi2::ChannelVoice;
use tutti_ump::{Group, Message, Ump};
use tutti_units::SampleRate;
use tutti_universal_sysex::universal::{Reader, Received};
use tutti_universal_sysex::{Addressed, DeviceId};

/// Turns a count of audio frames into the times that Active Sensing is judged by.
///
/// A *frame* is one sample for each channel of a stream. An [`InputReader`] reads no clock, so
/// you give it an [`Instant`] with each packet; this type makes one from the frame the packet
/// arrived at. Frame 0 is the start of the clock.
///
/// # Examples
///
/// At 48 kHz, frame 48 000 is one second in:
///
/// ```
/// use tutti_units::SampleRate;
/// use tutti_voice_allocation::{FrameClock, Instant};
///
/// let clock = FrameClock::new(SampleRate::new(48_000.0).unwrap());
/// assert_eq!(clock.instant(48_000), Instant::from_micros(1_000_000));
/// assert_eq!(clock.frame(Instant::from_micros(1_000_000)), 48_000);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameClock {
    sample_rate: SampleRate,
}

impl FrameClock {
    /// Creates the clock of a stream at `sample_rate`.
    ///
    /// See [`FrameClock`] for an example.
    #[must_use]
    pub const fn new(sample_rate: SampleRate) -> Self {
        Self { sample_rate }
    }

    /// Returns the time of frame `frame`, rounded down to a whole microsecond.
    ///
    /// See [`FrameClock`] for an example.
    #[must_use]
    pub fn instant(self, frame: u64) -> Instant {
        Instant::from_micros((frame as f64 * 1e6 / self.sample_rate.get()) as u64)
    }

    /// Returns the first frame whose time is `at` or later.
    ///
    /// Use it to find the frame at which to call
    /// [`InputReader::on_timeout`].
    ///
    /// See [`FrameClock`] for an example.
    #[must_use]
    pub fn frame(self, at: Instant) -> u64 {
        // `as` rounds toward zero, so this is at or before the frame wanted.
        let mut frame = (at.as_micros() as f64 * self.sample_rate.get() / 1e6) as u64;
        while self.instant(frame) < at {
            frame += 1;
        }
        frame
    }
}

/// What one packet means to an instrument.
///
/// An [`InputReader`] returns it, in a [`ReadPacket`]. See the reader for an example.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Input<'a> {
    /// A Universal System Exclusive message for this device or for all devices.
    ///
    /// These are standard messages such as Master Volume and tuning. Pass it to
    /// [`apply_universal`](crate::VoiceAllocator::apply_universal). It is complete with this
    /// packet, and the reader keeps it until the next one.
    Universal(&'a Addressed),
    /// System Reset (`FFH`): return the instrument to its power-up condition (MIDI 1.0 p.33).
    ///
    /// The reader has already dropped the message it was assembling.
    SystemReset,
    /// A MIDI 1.0 note, controller or other channel message, with its channel.
    ///
    /// [`VoiceAllocator::translate`](crate::VoiceAllocator::translate) turns it into the MIDI 2.0
    /// form that [`receive`](crate::VoiceAllocator::receive) takes.
    Midi1(MidiChannel, channel_voice::Message),
    /// A MIDI 2.0 note, controller or other channel message, with its channel.
    ///
    /// Pass both to [`receive`](crate::VoiceAllocator::receive).
    Midi2(MidiChannel, ChannelVoice),
    /// Any other packet of the Group, Active Sensing among them.
    ///
    /// The reader has counted it for Active Sensing, and it needs nothing more.
    Other,
}

/// One packet of the reader's Group, as [`InputReader::read`] returns it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReadPacket<'a> {
    /// Whether the input had been silent too long after Active Sensing when the packet
    /// arrived. Turn every voice off
    /// ([`turn_voices_off`](crate::VoiceAllocator::turn_voices_off)) before you apply
    /// [`input`](Self::input).
    pub timed_out: bool,
    /// What the packet is.
    pub input: Input<'a>,
}

/// Reads the packets of one Group for an instrument.
///
/// A *Universal MIDI Packet* (UMP) is one MIDI message as one to four 32-bit words. Each packet
/// belongs to one of 16 *Groups*, which work like separate cables. The reader takes the packets
/// of its Group and says what each one is.
///
/// *Active Sensing* is a message that a device repeats so that a broken cable is noticed. Once
/// one has arrived, more input of the Group must follow within 330 ms, or every voice is to be
/// turned off (MIDI 1.0, Active Sensing; General MIDI 2 section 5.1). The reader keeps that
/// time: [`read`](Self::read) says when a packet came too late, and while none comes, call
/// [`on_timeout`](Self::on_timeout) at the [`deadline`](Self::deadline). A System Reset ends
/// the rule until Active Sensing arrives again.
///
/// # Examples
///
/// A Note On is read from the reader's Group and not from another one:
///
/// ```
/// use tutti_midi1::{MidiChannel, channel_voice::NoteNumber};
/// use tutti_ump::midi2::{ChannelVoice, Velocity};
/// use tutti_ump::{Group, Message, Ump};
/// use tutti_voice_allocation::{DeviceId, Input, InputReader, Instant, ReadPacket};
///
/// let note = ChannelVoice::note_on(NoteNumber::new(60).unwrap(), Velocity::CENTER);
/// let packet = Ump::from(Message::midi2(MidiChannel::MIN, note)); // on the first Group
///
/// let mut reader = InputReader::new(Group::MIN, DeviceId::DEFAULT);
/// let now = Instant::from_micros(0);
/// let read = ReadPacket { timed_out: false, input: Input::Midi2(MidiChannel::MIN, note) };
/// assert_eq!(reader.read(packet, now), Some(read));
///
/// let mut elsewhere = InputReader::new(Group::new(1).unwrap(), DeviceId::DEFAULT);
/// assert_eq!(elsewhere.read(packet, now), None);
/// ```
///
/// Active Sensing followed by a second of silence:
///
/// ```
/// use tutti_midi1::system::{Message as SystemMessage, RealTime};
/// use tutti_ump::{Group, Message, Ump};
/// use tutti_voice_allocation::{DeviceId, InputReader, Instant};
///
/// let sensing = Message::System(Group::MIN, SystemMessage::RealTime(RealTime::ActiveSensing));
/// let mut reader = InputReader::new(Group::MIN, DeviceId::DEFAULT);
/// reader.read(Ump::from(sensing), Instant::from_micros(0));
/// let deadline = reader.deadline().unwrap();
/// assert!(!reader.on_timeout(Instant::from_micros(deadline.as_micros() - 1)));
/// assert!(reader.on_timeout(deadline));
/// assert_eq!(reader.deadline(), None);
/// ```
#[derive(Debug)]
pub struct InputReader {
    group: Group,
    reader: Reader,
    /// The last Universal System Exclusive message, which [`Input::Universal`] lends: it is
    /// many times the size of any other packet's reading.
    message: Option<Addressed>,
    /// The Active Sensing of the Group.
    active_sensing: Monitor,
}

impl InputReader {
    /// Creates a reader of `group` for the device numbered `device`.
    ///
    /// The device number picks which Universal messages are for this instrument.
    /// [`read`](Self::read) never allocates; this does.
    ///
    /// See [`InputReader`] for an example.
    #[must_use]
    pub fn new(group: Group, device: DeviceId) -> Self {
        Self {
            group,
            reader: Reader::new(group, device),
            message: None,
            active_sensing: Monitor::new(),
        }
    }

    /// Returns what `ump`, which arrived at `now`, means, or `None` if it belongs to another
    /// Group or to none.
    ///
    /// See [`InputReader`] for an example.
    pub fn read(&mut self, ump: Ump, now: Instant) -> Option<ReadPacket<'_>> {
        if ump.group() != Some(self.group) {
            return None;
        }
        let decoded = ump.decode();
        if let Ok(Message::System(_, system::Message::RealTime(RealTime::ActiveSensing))) = decoded
        {
            return Some(ReadPacket {
                timed_out: self.active_sensing.receive_active_sensing(now),
                input: Input::Other,
            });
        }
        let timed_out = self.active_sensing.receive_other(now);
        // The reader takes every other packet: a message that is no part of a System Exclusive
        // message ends an open one (M2-104 section 7.7.1).
        if let Some(received) = self.reader.push(ump) {
            let input = match received {
                Received::Message(addressed) => Input::Universal(self.message.insert(addressed)),
                // A Machine Control command in error: an instrument is no transport.
                Received::CommandErrors { .. } => Input::Other,
            };
            return Some(ReadPacket { timed_out, input });
        }
        let input = match decoded {
            Ok(Message::System(_, system::Message::RealTime(RealTime::Reset))) => {
                self.reader.reset();
                self.active_sensing = Monitor::new();
                Input::SystemReset
            }
            Ok(Message::Midi1ChannelVoice(address, message)) => {
                Input::Midi1(address.channel, message)
            }
            Ok(Message::Midi2ChannelVoice(address, message)) => {
                Input::Midi2(address.channel, message)
            }
            _ => Input::Other,
        };
        Some(ReadPacket { timed_out, input })
    }

    /// Returns when to call [`on_timeout`](Self::on_timeout) if no packet of the Group arrives
    /// before.
    ///
    /// It is `None` until Active Sensing has arrived, and after a timeout. See [`InputReader`]
    /// for an example.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.active_sensing.deadline()
    }

    /// Returns `true` if the input has been silent too long at `now`: turn every voice off.
    ///
    /// It returns `true` once for a silence, and `false` before the
    /// [`deadline`](Self::deadline). See [`InputReader`] for an example.
    #[must_use = "a timed out input turns off all voices"]
    pub fn on_timeout(&mut self, now: Instant) -> bool {
        self.active_sensing.on_timeout(now)
    }
}
