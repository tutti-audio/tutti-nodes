//! What the note-logic tests share: a one-voice patch, a `receive` at a channel, and
//! the Universal System Exclusive messages.

use tutti_midi1::MidiChannel;
use tutti_midi1::channel_voice::NoteNumber;
use tutti_midi1::{U7, U14};
use tutti_ump::midi2::{Attribute, ChannelVoice, Velocity};
use tutti_units::Amplitude;
use tutti_universal_sysex::{
    Addressed, DeviceId, Recipient, Universal, device_control, gm, universal,
};
use tutti_voice_allocation::{Patch, VoiceAllocator, VoiceCommand, VoiceSpec};

/// The device's own Device ID, as a recipient.
pub(crate) const OWN: Recipient = Recipient::Device(DeviceId::DEFAULT);
/// The all-call.
pub(crate) const ALL: Recipient = Recipient::AllCall;

/// `message` as `core` hears it, addressed to `to`.
pub(crate) fn apply_universal(
    core: &mut VoiceAllocator,
    recipient: Recipient,
    message: Universal,
) -> Vec<VoiceCommand> {
    core.apply_universal(Addressed {
        device_id: recipient,
        message,
    })
    .commands
    .to_vec()
}

fn device_control_message(message: device_control::Message) -> Universal {
    Universal::RealTime(universal::RealTime::DeviceControl(message))
}

pub(crate) fn volume(value: u16) -> Universal {
    device_control_message(device_control::Message::MasterVolume(
        U14::new(value).unwrap(),
    ))
}

pub(crate) fn balance(value: u16) -> Universal {
    device_control_message(device_control::Message::MasterBalance(
        U14::new(value).unwrap(),
    ))
}

pub(crate) fn coarse_tuning(value: u8) -> Universal {
    device_control_message(device_control::Message::MasterCoarseTuning(
        U7::new(value).unwrap(),
    ))
}

pub(crate) fn general_midi(mode: gm::Mode) -> Universal {
    Universal::NonRealTime(universal::NonRealTime::GeneralMidi(mode))
}

pub(crate) struct One;
impl Patch for One {
    fn voices(&self, _: MidiChannel, _: NoteNumber, _: Velocity, spec: &mut dyn FnMut(VoiceSpec)) {
        spec(VoiceSpec {
            group: None,
            scope: 0,
            tag: 0,
        });
    }
}

/// `message` on `channel`, every voice sounding at unit level.
pub(crate) fn receive(
    core: &mut VoiceAllocator,
    channel: u8,
    message: ChannelVoice,
) -> Vec<VoiceCommand> {
    core.receive(MidiChannel::new(channel).unwrap(), message, &One, |_| {
        Some(Amplitude::UNITY)
    })
    .to_vec()
}

/// A Note On of `key` at velocity `0x8000`.
pub(crate) fn note_on(key: u8) -> ChannelVoice {
    ChannelVoice::NoteOn {
        note: NoteNumber::new(key).unwrap(),
        velocity: Velocity::CENTER,
        attribute: Attribute::NoAttributeData,
    }
}
