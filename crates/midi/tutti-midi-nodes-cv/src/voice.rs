//! The one voice a node of this crate follows: `tutti-voicing`'s allocator with a polyphony of 1,
//! behind the Group and channel filter.

use tutti_buffers::Float;
use tutti_graph_node::{EventInput, Io};
use tutti_ump::controller_state::ControllerState;
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi1::channel_voice::{self, NoteNumber};
use tutti_ump::midi1::parameter_number::DataStep;
use tutti_ump::midi2::{ChannelVoice, Velocity};
use tutti_ump::translation::Translator;
use tutti_ump::{Group, Message, Ump};
use tutti_units::{Amplitude, Samples, Semitones};
use tutti_voicing::{
    Glide, Mode, NoteControl, Patch, VoiceAllocator, VoiceCommand, VoiceConfig, VoiceId, VoiceSpec,
};

/// Every note is one voice.
struct OneVoice;

impl Patch for OneVoice {
    fn voices(
        &self,
        _channel: MidiChannel,
        _key: NoteNumber,
        _velocity: Velocity,
        spec: &mut dyn FnMut(VoiceSpec),
    ) {
        spec(VoiceSpec {
            group: None,
            scope: 0,
            tag: 0,
        });
    }
}

/// Which messages a node reads.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Filter {
    pub(crate) group: Group,
    pub(crate) channel: Option<MidiChannel>,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            group: Group::MIN,
            channel: None,
        }
    }
}

/// The note the voice plays, or played last.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Current {
    id: VoiceId,
    pub(crate) channel: MidiChannel,
    key: NoteNumber,
    tune: Semitones,
    /// The note's own pitch in semitones from Note Number 0, when it was told one (a per-note
    /// bend or pitch, or a Note On attribute).
    told: Option<f64>,
    pub(crate) released: bool,
}

impl Current {
    /// The note's pitch in semitones from Note Number 0, without the channel's bend.
    pub(crate) fn pitch(&self) -> f64 {
        self.told
            .unwrap_or_else(|| f64::from(self.key.get()) + self.tune.get())
    }
}

/// What a packet told the voice.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Heard {
    pub(crate) channel: MidiChannel,
    /// The message, in its MIDI 2.0 form.
    pub(crate) message: ChannelVoice,
    /// The note it started or moved the voice to.
    pub(crate) struck: Option<Struck>,
}

/// What a packet did to the per-note controllers of the voice's note.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Expression {
    /// They are all back at their defaults: a new note, or a Per-Note Management reset.
    Clear,
    /// One took a value.
    Set(NoteControl),
}

/// Walks a block from frame `at`: gives `each` the packets at that frame and returns the frame of
/// the next one, or the end of the block.
pub(crate) fn events_at<F: Float>(
    io: &Io<'_, '_, F>,
    port: EventInput,
    at: usize,
    mut each: impl FnMut(Ump),
) -> usize {
    let (_, rest) = io.event_input(port).split_at(Samples::new(at));
    let Some((range, here)) = rest.segments().next() else {
        return io.block_frames().get();
    };
    for event in here {
        each(*event.value);
    }
    at + range.end
}

/// A note the voice started or moved to.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Struck {
    pub(crate) velocity: Velocity,
    pub(crate) glide: Option<Glide>,
    /// Whether it starts with an attack: a `Start`, not a `Retarget`.
    pub(crate) attack: bool,
}

#[derive(Debug)]
pub(crate) struct Voice {
    filter: Filter,
    translator: Translator,
    allocator: VoiceAllocator,
    current: Option<Current>,
}

impl Voice {
    pub(crate) fn new(mode: Mode, filter: Filter) -> Self {
        let rules = VoiceConfig::poly(core::num::NonZeroUsize::MIN).with_mode(mode);
        Self {
            filter,
            translator: Translator::new(),
            allocator: VoiceAllocator::new(rules),
            current: None,
        }
    }

    pub(crate) const fn current(&self) -> Option<&Current> {
        self.current.as_ref()
    }

    /// The channel's bend on the current note, in semitones.
    pub(crate) fn bend(&self) -> f64 {
        self.current
            .map_or(0.0, |note| self.allocator.channel_pitch(note.channel).get())
    }

    /// What `channel` has been told apart from its notes.
    pub(crate) fn channel(&self, channel: MidiChannel) -> &ControllerState {
        self.allocator.channel(channel)
    }

    /// Reads one packet, telling `expression` what it did to the per-note controllers. `None`
    /// for a packet the node does not read.
    pub(crate) fn hear(&mut self, ump: Ump, expression: impl FnMut(Expression)) -> Option<Heard> {
        if ump.group() != Some(self.filter.group) {
            return None;
        }
        // Data Increment and Decrement step a registered parameter only in MIDI 1.0.
        let step = match ump.decode() {
            Ok(Message::Midi1ChannelVoice(
                address,
                channel_voice::Message::ControlChange { controller, .. },
            )) => DataStep::from_controller(controller).map(|step| (address, step)),
            _ => None,
        };
        let ump = self.translator.push(ump)?;
        let Ok(Message::Midi2ChannelVoice(address, message)) = ump.decode() else {
            return None;
        };
        if self
            .filter
            .channel
            .is_some_and(|channel| channel != address.channel)
        {
            return None;
        }
        if let Some((from, step)) = step
            && let Some(rpn) = self.translator.selected_registered(from)
        {
            // It moves the channel's parameter; its commands are pitches `bend` reads.
            let _ = self.allocator.step_parameter(from.channel, rpn, step);
        }
        let struck = self.step(address.channel, message, expression);
        Some(Heard {
            channel: address.channel,
            message,
            struck,
        })
    }

    fn step(
        &mut self,
        channel: MidiChannel,
        message: ChannelVoice,
        mut expression: impl FnMut(Expression),
    ) -> Option<Struck> {
        let current = &mut self.current;
        let playing = current.map(|note| note.id);
        let commands = self.allocator.step(channel, message, &OneVoice, |id| {
            (Some(id) == playing).then_some(Amplitude::UNITY)
        });
        let mut struck = None;
        for &command in commands {
            match command {
                VoiceCommand::Start {
                    id,
                    channel,
                    key,
                    tune,
                    velocity,
                    glide,
                    ..
                } => {
                    *current = Some(Current {
                        id,
                        channel,
                        key,
                        tune,
                        told: None,
                        released: false,
                    });
                    expression(Expression::Clear);
                    struck = Some(Struck {
                        velocity,
                        glide,
                        attack: true,
                    });
                }
                VoiceCommand::Retarget {
                    id,
                    key,
                    tune,
                    velocity,
                    glide,
                } => {
                    if let Some(note) = current.as_mut().filter(|note| note.id == id) {
                        note.key = key;
                        note.tune = tune;
                        note.told = None;
                        expression(Expression::Clear);
                        struck = Some(Struck {
                            velocity,
                            glide,
                            attack: false,
                        });
                    }
                }
                VoiceCommand::Release { id, .. }
                | VoiceCommand::Cut(id)
                | VoiceCommand::Damp(id) => {
                    if let Some(note) = current.as_mut().filter(|note| note.id == id) {
                        note.released = true;
                    }
                }
                VoiceCommand::Recapture(id) => {
                    if let Some(note) = current.as_mut().filter(|note| note.id == id) {
                        note.released = false;
                    }
                }
                VoiceCommand::Tune { id, tune } => {
                    if let Some(note) = current.as_mut().filter(|note| note.id == id) {
                        note.tune = tune;
                    }
                }
                VoiceCommand::Control { id, control } => {
                    if let Some(note) = current.as_mut().filter(|note| note.id == id) {
                        if let NoteControl::Pitch(pitch) = control {
                            note.told = Some(pitch.note_number().get());
                        } else {
                            expression(Expression::Set(control));
                        }
                    }
                }
                VoiceCommand::ResetControls(id) => {
                    if let Some(note) = current.as_mut().filter(|note| note.id == id) {
                        note.told = None;
                        expression(Expression::Clear);
                    }
                }
                // The channel's bend is read from the allocator.
                VoiceCommand::Retune { .. } => {}
            }
        }
        struck
    }
}
