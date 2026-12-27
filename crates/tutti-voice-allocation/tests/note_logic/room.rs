//! What the allocator does where the receiver under it has no room left.

use std::num::NonZeroUsize;

use tutti_midi1::channel_voice::NoteNumber;
use tutti_ump::midi2::{ChannelVoice, ControlValue, PerNoteManagement};
use tutti_units::Losses;
use tutti_voice_allocation::{
    NoteControl, Retrigger, VoiceAllocator, VoiceCommand, VoiceConfig, VoiceId,
};

use crate::support::{note_on, receive};

fn layering(polyphony: usize) -> VoiceAllocator {
    let polyphony = NonZeroUsize::new(polyphony).unwrap();
    VoiceAllocator::new(VoiceConfig::poly(polyphony).with_retrigger(Retrigger::Layer))
}

fn started(commands: &[VoiceCommand]) -> VoiceId {
    commands
        .iter()
        .find_map(|command| match *command {
            VoiceCommand::Start { id, .. } => Some(id),
            _ => None,
        })
        .unwrap()
}

/// Four strikes of one key can be told apart. A fifth puts the first out with its
/// key still down, so no Note Off will find it: its voice is cut.
#[test]
fn a_note_put_out_with_its_key_down_has_its_voice_cut() {
    let mut core = layering(8);
    let first = started(&receive(&mut core, 0, note_on(60)));
    for _ in 1..4 {
        let commands = receive(&mut core, 0, note_on(60));
        assert!(
            !commands.contains(&VoiceCommand::Cut(first)),
            "{commands:?}"
        );
    }
    let commands = receive(&mut core, 0, note_on(60));
    assert!(commands.contains(&VoiceCommand::Cut(first)), "{commands:?}");
}

/// A Mono channel keeps each key that is down, to return to it. There is room for
/// the polyphony and one key of each note number; a key past it puts another out,
/// and the loss is counted.
#[test]
fn keys_past_the_room_are_counted() {
    let mut core = VoiceAllocator::new(VoiceConfig::mono());
    let room = u8::try_from(VoiceConfig::DEFAULT_POLYPHONY.get()).unwrap();
    for key in 0..128 {
        receive(&mut core, 0, note_on(key));
    }
    for key in 0..room {
        receive(&mut core, 1, note_on(key));
    }
    assert_eq!(core.losses(), Losses::ZERO);
    receive(&mut core, 1, note_on(room));
    assert_eq!(core.losses(), Losses::evicted(1));
}

/// A Per-Note Management reset takes a note's own values: its voice is told what stands in
/// their place as values it lost, not as values it was given.
#[test]
fn a_reset_note_loses_its_values() {
    let mut core = VoiceAllocator::new(VoiceConfig::default());
    let voice = started(&receive(&mut core, 0, note_on(60)));
    let note = NoteNumber::new(60).unwrap();
    let pressed = ChannelVoice::PolyPressure {
        note,
        value: ControlValue::MAX,
    };
    receive(&mut core, 0, pressed);
    let reset = ChannelVoice::PerNoteManagement {
        note,
        management: PerNoteManagement::Reset,
    };
    let commands = receive(&mut core, 0, reset);
    let lost = VoiceCommand::Cleared {
        id: voice,
        control: NoteControl::Pressure(ControlValue::MIN),
    };
    assert!(commands.contains(&lost), "{commands:?}");
}
