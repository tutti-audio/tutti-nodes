//! The one voice a node of this crate follows: `tutti-voice-allocation`'s allocator with a polyphony of 1,
//! behind the Group and channel filter, with the Universal System Exclusive reader and the
//! Active Sensing time of its input.

use tutti_buffers::Float;
use tutti_graph_node::{EventInput, Io};
use tutti_ump::controller_state::ControllerState;
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_ump::midi1::system::{self, RealTime};
use tutti_ump::midi2::{ChannelVoice, Velocity};
use tutti_ump::{Group, Message, Ump};
use tutti_units::{Amplitude, SampleRate, Samples, Semitones};
use tutti_universal_sysex::universal::{self, Reader, Received};
use tutti_universal_sysex::{Addressed, Universal};
use tutti_voice_allocation::{
    DeviceId, Glide, Instant, Layout, Mode, NoteControl, Patch, VoiceAllocator, VoiceCommand,
    VoiceConfig, VoiceId, VoiceSpec,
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
    /// The device ID whose Universal System Exclusive messages are read, besides All Call.
    pub(crate) device: DeviceId,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            group: Group::MIN,
            channel: None,
            device: DeviceId::DEFAULT,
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
pub(crate) enum Heard {
    /// A channel voice message.
    Message {
        channel: MidiChannel,
        /// The message, in its MIDI 2.0 form.
        message: ChannelVoice,
        /// The note it started or moved the voice to.
        struck: Option<Struck>,
    },
    /// A Universal System Exclusive message, which may have moved the pitch of the note and of
    /// channels.
    Universal,
    /// A General MIDI System message: notes muted, controllers and tuning in their initial
    /// state.
    SystemMessage,
    /// System Reset: the power-up condition.
    PowerUp,
}

/// What a packet did to the per-note controllers of the voice's note.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Expression {
    /// They are all back at their defaults: a new note, or a Per-Note Management reset.
    Clear,
    /// One took a value.
    Set(NoteControl),
}

/// Walks a block from frame `start`: gives `each` the packets at that frame and returns the frame of
/// the next one, or the end of the block.
pub(crate) fn events_at<F: Float>(
    io: &Io<'_, '_, F>,
    port: EventInput,
    start: usize,
    mut each: impl FnMut(Ump),
) -> usize {
    let (_, rest) = io.event_input(port).split_at(Samples::new(start));
    let Some((range, here)) = rest.segments().next() else {
        return io.block_frames().get();
    };
    for event in here {
        each(*event.value);
    }
    start + range.end
}

/// A note the voice started or moved to.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Struck {
    pub(crate) velocity: Velocity,
    pub(crate) glide: Option<Glide>,
    /// Whether it starts with an attack: a `Start`, not a `Retarget`.
    pub(crate) attack: bool,
}

/// Output frames as the instants the Active Sensing rule is told: frame 0 at the origin.
#[derive(Clone, Copy, Debug)]
struct Clock {
    sample_rate: f64,
}

impl Clock {
    /// The instant of output frame `frame`, to the whole microsecond before it.
    fn instant(self, frame: u64) -> Instant {
        Instant::from_micros((frame as f64 * 1e6 / self.sample_rate) as u64)
    }

    /// The first output frame whose instant is `at` or later.
    fn frame(self, at: Instant) -> u64 {
        let mut frame = (at.as_micros() as f64 * self.sample_rate / 1e6).ceil() as u64;
        // The product above may round to the frame before.
        while self.instant(frame) < at {
            frame += 1;
        }
        frame
    }
}

#[derive(Debug)]
pub(crate) struct Voice {
    filter: Filter,
    allocator: VoiceAllocator,
    reader: Reader,
    clock: Clock,
    current: Option<Current>,
}

impl Voice {
    /// A voice of `mode` reading what `filter` names, in a graph at `sample_rate`. Allocates
    /// the allocator's tables and the reader's buffer; nothing after this does.
    pub(crate) fn new(mode: Mode, filter: Filter, sample_rate: SampleRate) -> Self {
        let rules = VoiceConfig::poly(core::num::NonZeroUsize::MIN)
            .with_mode(mode)
            .with_device(filter.device);
        Self {
            filter,
            allocator: VoiceAllocator::new(rules),
            reader: Reader::new(filter.group, filter.device),
            clock: Clock {
                sample_rate: sample_rate.get(),
            },
            current: None,
        }
    }

    pub(crate) const fn current(&self) -> Option<&Current> {
        self.current.as_ref()
    }

    /// The channel's bend and tuning on the current note, in semitones.
    pub(crate) fn bend(&self) -> f64 {
        self.current
            .map_or(0.0, |note| self.allocator.channel_pitch(note.channel).get())
    }

    /// How far `channel`'s pitch stands from its keys, in semitones: the wheel, the channel
    /// tuning and the Master Tuning. A channel of an MPE zone shows its own wheel and tuning.
    pub(crate) fn channel_bend(&self, channel: MidiChannel) -> f64 {
        let zoned = self
            .allocator
            .layout()
            .is_some_and(|zones| zones.manager_of(channel).is_some());
        if zoned {
            self.allocator.channel(channel).pitch().get()
        } else {
            self.allocator.channel_pitch(channel).get()
        }
    }

    /// What `channel` has been told apart from its notes.
    pub(crate) fn channel(&self, channel: MidiChannel) -> &ControllerState {
        self.allocator.channel(channel)
    }

    fn reads(&self, channel: MidiChannel) -> bool {
        self.filter.channel.is_none_or(|own| own == channel)
    }

    /// The output frame at which the input has been silent too long, if Active Sensing has
    /// arrived.
    pub(crate) fn deadline_frame(&self) -> Option<u64> {
        self.allocator.deadline().map(|at| self.clock.frame(at))
    }

    /// Turns the voice off if the input has been silent too long at output frame `frame`.
    pub(crate) fn on_timeout(&mut self, frame: u64) {
        let commands = self.allocator.on_timeout(self.clock.instant(frame));
        // A timeout releases voices and moves no per-note controller.
        follow(&mut self.current, commands, |_| {});
    }

    /// Reads one packet at output frame `frame`, telling `expression` what it did to the
    /// per-note controllers. `None` for a packet that tells a node nothing.
    pub(crate) fn hear(
        &mut self,
        ump: Ump,
        frame: u64,
        mut expression: impl FnMut(Expression),
    ) -> Option<Heard> {
        if ump.group() != Some(self.filter.group) {
            return None;
        }
        let decoded = ump.decode();
        let now = self.clock.instant(frame);
        // Every message of the Group is one the Active Sensing rule hears, whatever its channel.
        if let Ok(Message::System(_, system::Message::RealTime(RealTime::ActiveSensing))) = decoded
        {
            let commands = self.allocator.receive_active_sensing(now);
            follow(&mut self.current, commands, expression);
            return None;
        }
        let commands = self.allocator.receive_other(now);
        follow(&mut self.current, commands, &mut expression);
        // The reader takes every packet: a message that is no part of a System Exclusive
        // message ends an open one (M2-104 section 7.7.1).
        if let Some(received) = self.reader.push(ump) {
            return match received {
                Received::Message(addressed) => Some(self.universal(addressed, expression)),
                // A Machine Control command in error: neither node is a transport.
                Received::CommandErrors { .. } => None,
            };
        }
        let (address, message) = match decoded {
            Ok(Message::System(_, system::Message::RealTime(RealTime::Reset))) => {
                self.allocator.reset();
                self.reader.reset();
                self.current = None;
                expression(Expression::Clear);
                return Some(Heard::PowerUp);
            }
            Ok(Message::Midi1ChannelVoice(address, message)) if self.reads(address.channel) => {
                // The MIDI 1.0 message as its MIDI 2.0 one, `None` for part of a sequence that
                // is not complete: the allocator keeps the parameter each channel selected.
                (address, self.allocator.translate(address.channel, message)?)
            }
            Ok(Message::Midi2ChannelVoice(address, message)) if self.reads(address.channel) => {
                (address, message)
            }
            _ => return None,
        };
        let struck = self.receive(address.channel, message, expression);
        Some(Heard::Message {
            channel: address.channel,
            message,
            struck,
        })
    }

    /// Applies a Universal System Exclusive message. A reply (a Bulk Tuning Dump) is dropped:
    /// a node of this crate has no event output to send it on.
    fn universal(&mut self, heard: Addressed, mut expression: impl FnMut(Expression)) -> Heard {
        let system_message = matches!(
            heard.message,
            Universal::NonRealTime(universal::NonRealTime::GeneralMidi(_))
        );
        let commands = self.allocator.apply_universal(heard).commands;
        follow(&mut self.current, commands, &mut expression);
        if !system_message {
            return Heard::Universal;
        }
        // The muted note keeps its pitch output, so take its tuning off too.
        if let Some(note) = &mut self.current {
            note.tune = Semitones::new(0.0);
            note.told = None;
        }
        expression(Expression::Clear);
        Heard::SystemMessage
    }

    fn receive(
        &mut self,
        channel: MidiChannel,
        message: ChannelVoice,
        expression: impl FnMut(Expression),
    ) -> Option<Struck> {
        let playing = self.current.map(|note| note.id);
        let commands = self.allocator.receive(channel, message, &OneVoice, |id| {
            (Some(id) == playing).then_some(Amplitude::UNITY)
        });
        follow(&mut self.current, commands, expression)
    }
}

/// Carries out on the one voice what the allocator said, and returns the note it started or
/// moved the voice to.
fn follow(
    current: &mut Option<Current>,
    commands: &[VoiceCommand],
    mut expression: impl FnMut(Expression),
) -> Option<Struck> {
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
            VoiceCommand::Release { id, .. } | VoiceCommand::Cut(id) | VoiceCommand::Damp(id) => {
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
                        note.told = Some(pitch.to_semitones().get());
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
            // The channel's bend is read from the allocator, and neither node has
            // programs that a channel's role would change.
            VoiceCommand::Retune { .. } | VoiceCommand::Role { .. } => {}
        }
    }
    struck
}
