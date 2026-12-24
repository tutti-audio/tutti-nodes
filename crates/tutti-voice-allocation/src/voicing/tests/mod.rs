//! The unit tests of the note logic, a module for each concept, and what they share.

use super::*;
use tutti_general_midi::channel::PERCUSSION_BANK;
use tutti_general_midi::modulation_depth_range::modulation_depth;
use tutti_general_midi::percussion::ORCHESTRA_SET;
use tutti_midi1::U7;
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::parameter_number::Rpn;
use tutti_ump::midi2::{
    Attribute, Bank, BendValue, ControlValue, Pitch, RegisteredPerNoteController,
};
use tutti_ump::reserved::MaybeReserved;
use tutti_universal_sysex::universal::Received;
use tutti_universal_sysex::{Recipient, Universal, gm, universal};

mod channels;
mod chase;
mod config;
mod mono;
mod poly;
mod random;
mod release;

/// One voice per note, no group.
struct One;

impl Patch for One {
    fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
        spec(VoiceSpec {
            group: None,
            scope: 0,
            tag: 0,
        });
    }
}

/// Two layers per note, both in `group` of `scope` (a stereo pair when the
/// group is not 0).
struct Pair {
    group: u16,
    scope: u32,
}

impl Patch for Pair {
    fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
        for tag in 0..2 {
            spec(VoiceSpec {
                group: NonZeroU16::new(self.group),
                scope: self.scope,
                tag,
            });
        }
    }
}

/// One voice in `group` of `scope`.
struct Grouped {
    scope: u32,
}

impl Patch for Grouped {
    fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
        spec(VoiceSpec {
            group: NonZeroU16::new(7),
            scope: self.scope,
            tag: 0,
        });
    }
}

const POLY: VoiceConfig = VoiceConfig::poly(NonZeroUsize::new(4).unwrap());

const MONO: VoiceConfig = VoiceConfig::mono();

const LEGATO: VoiceConfig = VoiceConfig::legato();

/// The instrument's side: the voices it has, in id order, carrying out the
/// commands.
struct Sim {
    core: VoiceAllocator,
    voices: Vec<Sounding>,
}

/// A voice the instrument has, and its envelope level.
struct Sounding {
    id: VoiceId,
    level: Amplitude,
}

fn voice_id(n: u64) -> VoiceId {
    VoiceId::new(n)
}

fn release(n: u64) -> VoiceCommand {
    VoiceCommand::Release {
        id: voice_id(n),
        velocity: Velocity::CENTER,
    }
}

impl Sim {
    fn new(rules: VoiceConfig) -> Self {
        Self {
            core: VoiceAllocator::new(rules),
            voices: vec![],
        }
    }
    fn send<P: Patch>(
        &mut self,
        channel: u8,
        message: ChannelVoice,
        patch: &P,
    ) -> Vec<VoiceCommand> {
        let voices = &self.voices;
        let commands = self
            .core
            .receive(MidiChannel::new(channel).unwrap(), message, patch, |id| {
                voices.iter().find(|v| v.id == id).map(|v| v.level)
            })
            .to_vec();
        for command in &commands {
            match *command {
                VoiceCommand::Start { id, steal, .. } => {
                    self.voices.retain(|v| Some(v.id) != steal);
                    self.voices.push(Sounding {
                        id,
                        level: Amplitude::new(1.0).unwrap(),
                    });
                }
                VoiceCommand::Cut(id) => self.voices.retain(|v| v.id != id),
                _ => {}
            }
        }
        commands
    }
    fn note_on(&mut self, channel: u8, key: u8) -> Vec<VoiceCommand> {
        self.note_on_with(channel, key, &One)
    }
    fn note_on_with<P: Patch>(&mut self, channel: u8, key: u8, patch: &P) -> Vec<VoiceCommand> {
        self.send(
            channel,
            ChannelVoice::NoteOn {
                note: NoteNumber::new(key).unwrap(),
                velocity: Velocity::CENTER,
                attribute: Attribute::NoAttributeData,
            },
            patch,
        )
    }
    fn note_off(&mut self, channel: u8, key: u8) -> Vec<VoiceCommand> {
        self.note_off_with(channel, key, &One)
    }
    fn note_off_with<P: Patch>(&mut self, channel: u8, key: u8, patch: &P) -> Vec<VoiceCommand> {
        self.send(
            channel,
            ChannelVoice::NoteOff {
                note: NoteNumber::new(key).unwrap(),
                velocity: Velocity::CENTER,
                attribute: Attribute::NoAttributeData,
            },
            patch,
        )
    }
    fn control_change(&mut self, channel: u8, number: u8, value: u8) -> Vec<VoiceCommand> {
        self.send(
            channel,
            ChannelVoice::ControlChange {
                controller: ControllerNumber::new(number).unwrap(),
                value: ControlValue::new(u32::from(value) << 25),
            },
            &One,
        )
    }
    fn end(&mut self, id: VoiceId) {
        self.voices.retain(|v| v.id != id);
    }
}

const EXCLUSIVE: VoiceConfig = POLY
    .with_exclusive_groups(true)
    .with_polyphony(NonZeroUsize::new(8).unwrap());

fn starts(c: &[VoiceCommand]) -> Vec<(u64, Option<u64>, u32)> {
    c.iter()
        .filter_map(|x| match x {
            VoiceCommand::Start {
                id, steal, spec, ..
            } => Some((id.0, steal.map(|v| v.0), spec.tag)),
            _ => None,
        })
        .collect()
}

fn program_change(program: u8, bank: Option<U7>) -> ChannelVoice {
    ChannelVoice::ProgramChange {
        program: U7::new(program).unwrap(),
        bank: bank.map(|msb| Bank { msb, lsb: U7::MIN }),
    }
}

/// Channels 10 and 11.
fn drum_channels() -> Set<MidiChannel> {
    [9, 10].into_iter().filter_map(MidiChannel::new).collect()
}
