//! Reading packets for an instrument: which are its own, and the time of a frame.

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
/// A *frame* is one sample for each channel of a stream. [`VoiceAllocator`] reads no clock, so
/// you give it an [`Instant`] with each message; this type makes one from the frame the message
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
///
/// [`VoiceAllocator`]: crate::VoiceAllocator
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
    /// [`VoiceAllocator::on_timeout`](crate::VoiceAllocator::on_timeout).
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
/// An [`InputReader`] returns it. See there for an example.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Input<'a> {
    /// Active Sensing, a message a device repeats to say it is still connected (`FEH`).
    ///
    /// Give it to [`receive_active_sensing`](crate::VoiceAllocator::receive_active_sensing) and do
    /// nothing else with it.
    ActiveSensing,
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
    /// Any other packet of the Group.
    ///
    /// It counts as input for Active Sensing and needs nothing more.
    Other,
}

/// Reads the packets of one Group for an instrument.
///
/// A *Universal MIDI Packet* (UMP) is one MIDI message as one to four 32-bit words. Each packet
/// belongs to one of 16 *Groups*, which work like separate cables. The reader takes the packets
/// of its Group and says what each one is.
///
/// Every [`Input`] except [`Input::ActiveSensing`] counts for the Active Sensing rule. Call
/// [`VoiceAllocator::receive_other`](crate::VoiceAllocator::receive_other), or the
/// [`VoiceTable`](crate::VoiceTable) method of that name, before you apply it.
///
/// # Examples
///
/// A Note On is read from the reader's Group and not from another one:
///
/// ```
/// use tutti_midi1::{MidiChannel, channel_voice::NoteNumber};
/// use tutti_ump::midi2::{ChannelVoice, Velocity};
/// use tutti_ump::{Group, Message, Ump};
/// use tutti_voice_allocation::{DeviceId, Input, InputReader};
///
/// let note = ChannelVoice::note_on(NoteNumber::new(60).unwrap(), Velocity::CENTER);
/// let packet = Ump::from(Message::midi2(MidiChannel::MIN, note)); // on the first Group
///
/// let mut reader = InputReader::new(Group::MIN, DeviceId::DEFAULT);
/// assert_eq!(reader.read(packet), Some(Input::Midi2(MidiChannel::MIN, note)));
///
/// let mut elsewhere = InputReader::new(Group::new(1).unwrap(), DeviceId::DEFAULT);
/// assert_eq!(elsewhere.read(packet), None);
/// ```
#[derive(Debug)]
pub struct InputReader {
    group: Group,
    reader: Reader,
    /// The last Universal System Exclusive message, which [`Input::Universal`] lends: it is
    /// many times the size of any other packet's reading.
    message: Option<Addressed>,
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
        }
    }

    /// Returns what `ump` means, or `None` if it belongs to another Group or to none.
    ///
    /// See [`InputReader`] for an example.
    pub fn read(&mut self, ump: Ump) -> Option<Input<'_>> {
        if ump.group() != Some(self.group) {
            return None;
        }
        let decoded = ump.decode();
        if let Ok(Message::System(_, system::Message::RealTime(RealTime::ActiveSensing))) = decoded
        {
            return Some(Input::ActiveSensing);
        }
        // The reader takes every other packet: a message that is no part of a System Exclusive
        // message ends an open one (M2-104 section 7.7.1).
        if let Some(received) = self.reader.push(ump) {
            return Some(match received {
                Received::Message(addressed) => Input::Universal(self.message.insert(addressed)),
                // A Machine Control command in error: an instrument is no transport.
                Received::CommandErrors { .. } => Input::Other,
            });
        }
        Some(match decoded {
            Ok(Message::System(_, system::Message::RealTime(RealTime::Reset))) => {
                self.reader.reset();
                Input::SystemReset
            }
            Ok(Message::Midi1ChannelVoice(address, message)) => {
                Input::Midi1(address.channel, message)
            }
            Ok(Message::Midi2ChannelVoice(address, message)) => {
                Input::Midi2(address.channel, message)
            }
            _ => Input::Other,
        })
    }
}
