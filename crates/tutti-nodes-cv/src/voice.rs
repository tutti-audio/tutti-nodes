//! The voices a node of this crate follows: `tutti-voice-allocation`'s allocator, behind the
//! Group and channel filter, with the Universal System Exclusive reader and the Active Sensing
//! time of its input. What the allocator commands is carried out on a [`Notes`]: the one note of
//! a monophonic node ([`Voice`]'s default), or the [`Slots`] of a polyphonic one.

use core::num::NonZeroUsize;
use tutti_buffers::Float;
use tutti_graph_node::{EventInput, Io};
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi2::{ControlValue, Velocity};
use tutti_ump::{Group, Ump};
use tutti_units::{Amplitude, Frame, SampleRate, Samples, Semitones};
use tutti_universal_sysex::universal;
use tutti_universal_sysex::{Addressed, Universal};
use tutti_voice_allocation::{
    Changes, ChannelSettings, DeviceId, FrameClock, Glide, Input, InputReader, Layout, Mode,
    NoteControl, Patch, ReadPacket, ReleasedOrder, Steal, Strike, VoiceAllocator, VoiceCommand,
    VoiceConfig, VoiceId, VoicePitch, VoiceSpec,
};

/// Every note is one voice.
struct OneVoice;

impl Patch for OneVoice {
    fn voices(&self, _: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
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

impl Filter {
    fn reads(self, channel: MidiChannel) -> bool {
        self.channel.is_none_or(|own| own == channel)
    }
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

/// The note a voice plays, or played last.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Current {
    id: VoiceId,
    pub(crate) channel: MidiChannel,
    pitch: VoicePitch,
    pub(crate) released: bool,
}

impl Current {
    /// The note's pitch in semitones from Note Number 0, without the channel's bend.
    pub(crate) fn pitch(&self) -> f64 {
        self.pitch.pitch().get()
    }
}

/// What a packet told the voices.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Heard {
    /// A channel voice message.
    Message {
        channel: MidiChannel,
        /// The note it started or moved a voice to.
        struck: Option<Struck>,
    },
    /// A Universal System Exclusive message, which may have moved the pitch of notes and of
    /// channels.
    Universal,
    /// A General MIDI System message: notes muted, controllers and tuning in their initial
    /// state.
    SystemMessage,
    /// System Reset: the power-up condition.
    PowerUp,
}

/// What a packet did to the per-note controllers of a voice's note.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Expression {
    /// The voice's note has none: it is a new one, or the voice plays none.
    Clear,
    /// One took a value.
    Set(NoteControl),
    /// The note lost the value of one.
    Unset(NoteControl),
}

/// Walks a block from frame `start`: gives `each` the packets at that frame and returns the frame
/// of the next one, or the end of the block.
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

/// A note a voice started or moved to.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Struck {
    /// The voice, by its place among the node's.
    pub(crate) voice: usize,
    pub(crate) velocity: Velocity,
    pub(crate) glide: Option<Glide>,
    /// Whether it starts with an attack: a `Start`, not a `Retarget`.
    pub(crate) attack: bool,
}

/// A glide in progress, as an offset from the note's pitch that shrinks to nothing.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ramp {
    /// Semitones from the note's pitch at the first frame.
    offset: f64,
    /// The output frame the glide starts at.
    start: u64,
    /// Its length in frames.
    frames: f64,
}

impl Ramp {
    /// The ramp of `glide`, which starts at output frame `frame` towards `note`.
    pub(crate) fn new(glide: Glide, note: &Current, frame: u64, sample_rate: f64) -> Self {
        Self {
            offset: note.pitch.glide_offset(glide).get(),
            start: frame,
            frames: glide.time.get() * sample_rate,
        }
    }

    /// The offset at output frame `frame`, `None` once the glide has arrived.
    pub(crate) fn offset_at(self, frame: u64) -> Option<f64> {
        let done = (frame - self.start) as f64;
        (done < self.frames).then(|| self.offset * (1.0 - done / self.frames))
    }
}

/// The notes of a node's voices, as the allocator commands them.
pub(crate) trait Notes {
    /// What the allocator is told of the voice `id` at output frame `frame`.
    fn level(&self, id: VoiceId, frame: u64) -> Option<Amplitude>;

    /// Carries out what the allocator said at output frame `frame`, telling `expression` what
    /// it did to the per-note controllers of each voice, and returns the note it started or
    /// moved a voice to.
    fn follow(
        &mut self,
        commands: &[VoiceCommand],
        frame: u64,
        expression: &mut dyn FnMut(usize, Expression),
    ) -> Option<Struck>;

    /// Forgets every note.
    fn clear(&mut self, expression: &mut dyn FnMut(usize, Expression));
}

/// Tells the pressure a start or a move says the note has.
fn pressed(voice: usize, pressure: ControlValue, expression: &mut dyn FnMut(usize, Expression)) {
    if pressure != ControlValue::MIN {
        expression(voice, Expression::Set(NoteControl::Pressure(pressure)));
    }
}

/// The pressure `command` says the note it starts has.
fn pressure_of(command: VoiceCommand) -> ControlValue {
    match command {
        VoiceCommand::Start { pressure, .. } => pressure,
        _ => ControlValue::MIN,
    }
}

/// A new note, which `command` starts.
fn started(command: VoiceCommand) -> Option<(Current, Struck)> {
    let VoiceCommand::Start {
        id,
        channel,
        key,
        tune,
        own_pitch,
        velocity,
        glide,
        ..
    } = command
    else {
        return None;
    };
    let note = Current {
        id,
        channel,
        pitch: VoicePitch::new(key, tune).with_own_pitch(own_pitch),
        released: false,
    };
    let struck = Struck {
        voice: 0,
        velocity,
        glide,
        attack: true,
    };
    Some((note, struck))
}

/// The id `command` names, for a command on a voice that is there.
fn named(command: VoiceCommand) -> Option<VoiceId> {
    match command {
        VoiceCommand::Retarget { id, .. }
        | VoiceCommand::Release { id, .. }
        | VoiceCommand::Tune { id, .. }
        | VoiceCommand::Control { id, .. }
        | VoiceCommand::Cleared { id, .. }
        | VoiceCommand::Cut(id)
        | VoiceCommand::Damp(id)
        | VoiceCommand::Recapture(id) => Some(id),
        // The channel's bend is read from the allocator, and no node of this crate has programs
        // that a channel's role would change.
        VoiceCommand::Start { .. }
        | VoiceCommand::Retune { .. }
        | VoiceCommand::Role { .. }
        | VoiceCommand::ResetPitches => None,
    }
}

/// Carries out on `note`, the voice `voice`, a command that names it.
fn apply(
    note: &mut Current,
    voice: usize,
    command: VoiceCommand,
    expression: &mut dyn FnMut(usize, Expression),
) -> Option<Struck> {
    match command {
        VoiceCommand::Retarget {
            key,
            tune,
            own_pitch,
            pressure,
            velocity,
            glide,
            ..
        } => {
            note.pitch = VoicePitch::new(key, tune).with_own_pitch(own_pitch);
            // A releasing voice that is moved leaves its release.
            note.released = false;
            expression(voice, Expression::Clear);
            pressed(voice, pressure, expression);
            return Some(Struck {
                voice,
                velocity,
                glide,
                attack: false,
            });
        }
        VoiceCommand::Release { .. } | VoiceCommand::Cut(_) | VoiceCommand::Damp(_) => {
            note.released = true;
        }
        VoiceCommand::Recapture(_) => note.released = false,
        VoiceCommand::Tune { tune, .. } => note.pitch.set_tune(tune),
        VoiceCommand::Control { control, .. } => {
            if let NoteControl::Pitch { key, per_note_bend } = control {
                note.pitch.set_pitch(key + per_note_bend);
            } else {
                expression(voice, Expression::Set(control));
            }
        }
        VoiceCommand::Cleared { control, .. } => {
            if let NoteControl::Pitch { key, per_note_bend } = control {
                note.pitch.set_pitch(key + per_note_bend);
            } else {
                expression(voice, Expression::Unset(control));
            }
        }
        VoiceCommand::Start { .. }
        | VoiceCommand::Retune { .. }
        | VoiceCommand::Role { .. }
        | VoiceCommand::ResetPitches => {}
    }
    None
}

impl Current {
    /// The note at its key's own pitch, as [`VoiceCommand::ResetPitches`] leaves it.
    fn reset_pitch(&mut self) {
        self.pitch = VoicePitch::new(self.pitch.key(), Semitones::new(0.0));
    }
}

/// The one voice of a monophonic node.
impl Notes for Option<Current> {
    fn level(&self, id: VoiceId, _: u64) -> Option<Amplitude> {
        self.as_ref()
            .filter(|note| note.id == id)
            .map(|_| Amplitude::UNITY)
    }

    fn follow(
        &mut self,
        commands: &[VoiceCommand],
        _: u64,
        expression: &mut dyn FnMut(usize, Expression),
    ) -> Option<Struck> {
        let mut struck = None;
        for &command in commands {
            if let Some((note, start)) = started(command) {
                *self = Some(note);
                expression(0, Expression::Clear);
                pressed(0, pressure_of(command), expression);
                struck = Some(start);
            } else if command == VoiceCommand::ResetPitches {
                if let Some(note) = self {
                    note.reset_pitch();
                }
                expression(0, Expression::Clear);
            } else if let Some(note) = self.as_mut().filter(|note| named(command) == Some(note.id))
            {
                struck = apply(note, 0, command, expression).or(struck);
            }
        }
        struck
    }

    fn clear(&mut self, expression: &mut dyn FnMut(usize, Expression)) {
        *self = None;
        expression(0, Expression::Clear);
    }
}

/// One voice of a polyphonic node.
#[derive(Clone, Copy, Debug, Default)]
struct Slot {
    note: Option<Current>,
    /// Whether the allocator still has the note: it has it until another takes the voice, or a
    /// command cuts it.
    live: bool,
    /// The output frame the note was released or cut at.
    released_at: u64,
}

/// The voices of a polyphonic node, as many as it was made with.
#[derive(Debug)]
pub(crate) struct Slots {
    voices: Vec<Slot>,
    /// Whether the allocator is told that a released note has ended: under [`Steal::Never`],
    /// which takes no voice, a released note would otherwise keep its voice for good.
    release_ends: bool,
}

impl Slots {
    pub(crate) fn new(voices: usize, steal: Steal) -> Self {
        Self {
            voices: vec![Slot::default(); voices],
            release_ends: steal == Steal::Never,
        }
    }

    pub(crate) fn note(&self, voice: usize) -> Option<&Current> {
        self.voices.get(voice)?.note.as_ref()
    }

    fn holder(&self, id: VoiceId) -> Option<usize> {
        self.voices
            .iter()
            .position(|slot| slot.live && slot.note.is_some_and(|note| note.id == id))
    }

    /// The voice for a note that takes no other's: the first that never played, else the one
    /// whose note ended longest ago.
    fn unused(&self) -> usize {
        self.voices
            .iter()
            .enumerate()
            .min_by_key(|(_, slot)| {
                let ended = !slot.live || slot.note.is_some_and(|note| note.released);
                (slot.note.is_some(), !ended, slot.released_at)
            })
            .map_or(0, |(voice, _)| voice)
    }
}

impl Notes for Slots {
    /// A node has no envelope: a voice it has is at full level, and the allocator chooses
    /// among released ones by when they were released ([`ReleasedOrder::LongestAgo`]).
    fn level(&self, id: VoiceId, _: u64) -> Option<Amplitude> {
        let slot = &self.voices[self.holder(id)?];
        let ended = self.release_ends && slot.note.is_some_and(|note| note.released);
        (!ended).then_some(Amplitude::UNITY)
    }

    fn follow(
        &mut self,
        commands: &[VoiceCommand],
        frame: u64,
        expression: &mut dyn FnMut(usize, Expression),
    ) -> Option<Struck> {
        let mut struck = None;
        for &command in commands {
            if let Some((note, start)) = started(command) {
                let taken = match command {
                    VoiceCommand::Start { steal, .. } => steal.and_then(|id| self.holder(id)),
                    _ => None,
                };
                let voice = taken.unwrap_or_else(|| self.unused());
                if let Some(slot) = self.voices.get_mut(voice) {
                    *slot = Slot {
                        note: Some(note),
                        live: true,
                        released_at: 0,
                    };
                    expression(voice, Expression::Clear);
                    pressed(voice, pressure_of(command), expression);
                    struck = Some(Struck { voice, ..start });
                }
                continue;
            }
            if command == VoiceCommand::ResetPitches {
                for (voice, slot) in self.voices.iter_mut().enumerate() {
                    if let Some(note) = &mut slot.note {
                        note.reset_pitch();
                    }
                    expression(voice, Expression::Clear);
                }
                continue;
            }
            let Some(voice) = named(command).and_then(|id| self.holder(id)) else {
                continue;
            };
            let slot = &mut self.voices[voice];
            let Some(note) = &mut slot.note else {
                continue;
            };
            let released = note.released;
            struck = apply(note, voice, command, expression).or(struck);
            if note.released && !released {
                slot.released_at = frame;
            }
            if matches!(command, VoiceCommand::Cut(_)) {
                slot.live = false;
            }
        }
        struck
    }

    fn clear(&mut self, expression: &mut dyn FnMut(usize, Expression)) {
        for (voice, slot) in self.voices.iter_mut().enumerate() {
            *slot = Slot::default();
            expression(voice, Expression::Clear);
        }
    }
}

#[derive(Debug)]
pub(crate) struct Voice<N = Option<Current>> {
    filter: Filter,
    allocator: VoiceAllocator,
    input: InputReader,
    clock: FrameClock,
    notes: N,
}

impl Voice {
    /// A voice of `mode` reading what `filter` names, in a graph at `sample_rate`. Allocates
    /// the allocator's tables and the reader's buffer; nothing after this does.
    pub(crate) fn new(mode: Mode, filter: Filter, sample_rate: SampleRate) -> Self {
        let rules = VoiceConfig::poly(NonZeroUsize::MIN).with_mode(mode);
        Self::with_notes(rules, filter, sample_rate, None)
    }

    pub(crate) const fn current(&self) -> Option<&Current> {
        self.notes.as_ref()
    }

    /// The channel's bend and tuning on the current note, in semitones.
    pub(crate) fn bend(&self) -> f64 {
        self.current().map_or(0.0, |note| self.note_bend(note))
    }
}

impl Voice<Slots> {
    /// `voices` voices, of which `steal` says which gives way, as [`Voice::new`] otherwise.
    pub(crate) fn polyphonic(
        voices: NonZeroUsize,
        steal: Steal,
        filter: Filter,
        sample_rate: SampleRate,
    ) -> Self {
        let rules = VoiceConfig::poly(voices)
            .with_steal(steal)
            .with_released_order(ReleasedOrder::LongestAgo);
        Self::with_notes(rules, filter, sample_rate, Slots::new(voices.get(), steal))
    }

    pub(crate) fn note(&self, voice: usize) -> Option<&Current> {
        self.notes.note(voice)
    }
}

impl<N: Notes> Voice<N> {
    fn with_notes(rules: VoiceConfig, filter: Filter, sample_rate: SampleRate, notes: N) -> Self {
        Self {
            filter,
            allocator: VoiceAllocator::new(rules.with_device(filter.device)),
            input: InputReader::new(filter.group, filter.device),
            clock: FrameClock::new(sample_rate),
            notes,
        }
    }

    /// The channel's bend and tuning on `note`, in semitones.
    pub(crate) fn note_bend(&self, note: &Current) -> f64 {
        self.allocator.channel_pitch(note.channel).get()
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
    pub(crate) fn channel(&self, channel: MidiChannel) -> &ChannelSettings {
        self.allocator.channel(channel)
    }

    /// `channel`'s settings as they act: a routed controller reads its start.
    pub(crate) fn acting_channel(&self, channel: MidiChannel) -> ChannelSettings {
        self.allocator.acting_channel(channel)
    }

    /// The value `controller` of `channel` acts at.
    pub(crate) fn acting_controller(
        &self,
        channel: MidiChannel,
        controller: ControllerNumber,
    ) -> ControlValue {
        self.allocator.acting_controller(channel, controller)
    }

    /// What the last message changed.
    pub(crate) fn changes(&self) -> Changes {
        self.allocator.changes()
    }

    /// The output frame at which the input has been silent too long, if Active Sensing has
    /// arrived.
    pub(crate) fn deadline_frame(&self) -> Option<u64> {
        self.input.deadline().map(|at| self.clock.frame(at).get())
    }

    /// Turns the voices off if the input has been silent too long at output frame `frame`.
    /// Whether the input has been silent too long at `frame`, which turns the voices off: the
    /// first frame it is so, and then [`changes`](Self::changes) says what came up with them.
    pub(crate) fn on_timeout(&mut self, frame: u64) -> bool {
        let silent = self.input.on_timeout(self.clock.instant(Frame::new(frame)));
        if silent {
            // A timeout releases voices and moves no per-note controller.
            let commands = self.allocator.turn_voices_off();
            self.notes.follow(commands, frame, &mut |_, _| {});
        }
        silent
    }

    /// Reads one packet at output frame `frame`, telling `expression` what it did to the
    /// per-note controllers of each voice. `None` for a packet that tells a node nothing.
    pub(crate) fn hear(
        &mut self,
        ump: Ump,
        frame: u64,
        mut expression: impl FnMut(usize, Expression),
    ) -> Option<Heard> {
        let ReadPacket { timed_out, input } = self
            .input
            .read(ump, self.clock.instant(Frame::new(frame)))?;
        if timed_out {
            let commands = self.allocator.turn_voices_off();
            self.notes.follow(commands, frame, &mut expression);
        }
        let (channel, message) = match input {
            Input::Universal(&addressed) => {
                return Some(self.universal(addressed, frame, &mut expression));
            }
            Input::SystemReset => {
                self.allocator.reset();
                self.notes.clear(&mut expression);
                return Some(Heard::PowerUp);
            }
            Input::Midi1(channel, message) if self.filter.reads(channel) => {
                // The MIDI 1.0 message as its MIDI 2.0 one, `None` for part of a sequence that
                // is not complete: the allocator keeps the parameter each channel selected. Such
                // a part strikes no note, and may be a controller all the same.
                let Some(message) = self.allocator.translate(channel, message) else {
                    return Some(Heard::Message {
                        channel,
                        struck: None,
                    });
                };
                (channel, message)
            }
            Input::Midi2(channel, message) if self.filter.reads(channel) => (channel, message),
            _ => return None,
        };
        let notes = &self.notes;
        let commands = self
            .allocator
            .receive(channel, message, &OneVoice, |id| notes.level(id, frame));
        let struck = self.notes.follow(commands, frame, &mut expression);
        Some(Heard::Message { channel, struck })
    }

    /// Applies a Universal System Exclusive message. A reply (a Bulk Tuning Dump) is dropped:
    /// a node of this crate has no event output to send it on.
    fn universal(
        &mut self,
        heard: Addressed,
        frame: u64,
        expression: &mut dyn FnMut(usize, Expression),
    ) -> Heard {
        let system_message = matches!(
            heard.message,
            Universal::NonRealTime(universal::NonRealTime::GeneralMidi(_))
        );
        let commands = self.allocator.apply_universal(heard).commands;
        self.notes.follow(commands, frame, expression);
        if system_message {
            Heard::SystemMessage
        } else {
            Heard::Universal
        }
    }
}
