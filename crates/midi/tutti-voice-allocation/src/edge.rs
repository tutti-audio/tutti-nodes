//! What an instrument's event input reads of a packet before the note logic: the messages of
//! one Group, the Universal System Exclusive messages among them, System Reset and Active
//! Sensing, and the time of a frame for the Active Sensing rule.

use tutti_midi1::channel_voice;
use tutti_midi1::system::{self, RealTime};
use tutti_midi1::{Instant, MidiChannel};
use tutti_ump::midi2::ChannelVoice;
use tutti_ump::{Group, Message, Ump};
use tutti_units::SampleRate;
use tutti_universal_sysex::universal::{Reader, Received};
use tutti_universal_sysex::{Addressed, DeviceId};

/// The frames of a stream at a sample rate as the [`Instant`]s the Active Sensing rule is told
/// ([`VoiceAllocator::receive_active_sensing`](crate::VoiceAllocator::receive_active_sensing)):
/// frame 0 at the origin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameClock {
    sample_rate: SampleRate,
}

impl FrameClock {
    /// The clock of a stream at `sample_rate`.
    #[must_use]
    pub const fn new(sample_rate: SampleRate) -> Self {
        Self { sample_rate }
    }

    /// The instant of frame `frame`, to the whole microsecond before it.
    #[must_use]
    pub fn instant(self, frame: u64) -> Instant {
        Instant::from_micros((frame as f64 * 1e6 / self.sample_rate.get()) as u64)
    }

    /// The first frame whose instant is `at` or later.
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

/// What a packet of the Group an [`InputReader`] reads is to an instrument.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Input<'a> {
    /// Active Sensing (`FEH`): give it to the Active Sensing rule, and nothing else.
    ActiveSensing,
    /// A Universal System Exclusive message to this device or to all devices, complete with
    /// this packet. The reader keeps it until the next one.
    Universal(&'a Addressed),
    /// System Reset (`FFH`): the power-up condition (MIDI 1.0 p.33). The reader has dropped
    /// what it was assembling.
    SystemReset,
    /// A MIDI 1.0 Channel Voice message.
    Midi1(MidiChannel, channel_voice::Message),
    /// A MIDI 2.0 Channel Voice message.
    Midi2(MidiChannel, ChannelVoice),
    /// Any other packet: input, which restarts the Active Sensing time, and nothing more.
    Other,
}

/// Reads the packets of one Group for an instrument.
///
/// Every [`Input`] but [`Input::ActiveSensing`] is input the Active Sensing rule hears: the
/// instrument calls [`VoiceAllocator::receive_other`](crate::VoiceAllocator::receive_other)
/// (or the table's) before it applies it.
#[derive(Debug)]
pub struct InputReader {
    group: Group,
    reader: Reader,
    /// The last Universal System Exclusive message, which [`Input::Universal`] lends: it is
    /// many times the size of any other packet's reading.
    message: Option<Addressed>,
}

impl InputReader {
    /// A reader of `group` for the device `device`. Allocates the Universal System Exclusive
    /// reader's buffer; [`read`](Self::read) never allocates.
    #[must_use]
    pub fn new(group: Group, device: DeviceId) -> Self {
        Self {
            group,
            reader: Reader::new(group, device),
            message: None,
        }
    }

    /// What `ump` is, or `None` for a packet of another Group or of none.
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
