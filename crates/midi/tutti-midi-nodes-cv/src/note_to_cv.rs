//! [`NoteToCv`]: notes as gate, trigger, pitch and velocity signals.

use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::{
    AudioOutput, Declaration, EventInput, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::Ports;
use tutti_nodes_idle::Idle;
use tutti_ump::Group;
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_units::{RoundFrom, Tail, Velocity};
use tutti_voice_allocation::{DeviceId, Glide, Mode};

use crate::voice::{Filter, Heard, Voice, events_at};

/// Plays the notes of an event input as control signals: `tutti-voice-allocation`'s `VoiceAllocator` with
/// one voice.
///
/// The ports are one event input and four mono outputs, in this order:
///
/// 1. **gate**: 1 while the note is on (a key, or a pedal that keeps it), else 0.
/// 2. **trigger**: 1 for the one frame a note starts with an attack (the allocator's `Start`), else 0. A
///    legato move to another key gives none.
/// 3. **pitch**: octaves above the reference note, with the channel's bend and tuning, the note's
///    per-note pitch and the glide. It stays where it was after the gate falls.
/// 4. **velocity**: the last note's, `0..=1`, kept until the next note.
///
/// Every output changes at the frame of the event that changes it.
///
/// The pitch is what an oscillator's frequency input adds to its cell in octaves: set the cell to
/// the frequency the reference note has in the app's tuning (440 Hz for Note Number 69).
///
/// Glide is MIDI's alone: Portamento Time (CC 5 and 37), Portamento On (CC 65) and Portamento
/// Control (CC 84), as the allocator reads them. The pitch leaves the source key at the note's frame and
/// reaches the note's own after the glide's time, linearly in octaves.
///
/// The node reports idle only while all four outputs are zero and no glide runs, which is until
/// its first note: after one, the velocity stays.
///
/// # System messages
///
/// The messages of the node's Group beside the notes, whatever its channel:
///
/// - **Universal System Exclusive** to its device ID or to all devices, as the allocator's
///   `apply_universal` reads it. Master Fine and Coarse Tuning and the MIDI Tuning Standard move
///   the pitch. A Bulk Tuning Dump Request is not answered (the node has no event output), and
///   Master Volume and Balance move no signal.
/// - **GM System On, Level 2 System On and GM System Off** drop the gate and put the
///   controllers and the tuning in their initial state; the velocity stays. System On leaves
///   every channel polyphonic and Channel 10 a Rhythm Channel (General MIDI 2 sections 2.5 and
///   4.9), so until a System Off the voice goes to the latest note and none is returned to,
///   with an attack at each, in a legato node too.
/// - **Active Sensing**: after one, more than 330 ms with no message of the Group releases the
///   note and lifts the pedals (MIDI 1.0 p.32). The time is that of the output frames at the
///   graph's sample rate.
/// - **System Reset** returns the node to what a new one is: every output zero.
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_midi_nodes_cv::NoteToCv;
/// use tutti_ump::midi1::{MidiChannel, channel_voice::NoteNumber};
///
/// let a4 = NoteNumber::new(69).unwrap();
/// let mut node = NoteToCv::legato(a4).with_channel(MidiChannel::MIN);
/// let (declaration, _processor) = prepare_alone::<f32>(&mut node, &RenderConfig::default())?;
/// assert_eq!(declaration.event_inputs().len(), 1);
/// assert_eq!(declaration.audio_outputs().len(), 4);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
#[derive(Clone, Copy, Debug)]
pub struct NoteToCv {
    reference: NoteNumber,
    mode: Mode,
    filter: Filter,
}

impl NoteToCv {
    fn new(reference: NoteNumber, mode: Mode) -> Self {
        Self {
            reference,
            mode,
            filter: Filter::default(),
        }
    }

    /// A node whose every new note starts with an attack, with `reference` as the note of pitch 0.
    /// A key let go while others are down returns to the latest of them, with an attack.
    #[must_use]
    pub fn mono(reference: NoteNumber) -> Self {
        Self::new(reference, Mode::Mono)
    }

    /// A node that moves to a key struck while another is down without an attack, with
    /// `reference` as the note of pitch 0.
    #[must_use]
    pub fn legato(reference: NoteNumber) -> Self {
        Self::new(reference, Mode::Legato)
    }

    /// The node reading the messages of `group` (the first Group without this).
    #[must_use]
    pub const fn with_group(mut self, group: Group) -> Self {
        self.filter.group = group;
        self
    }

    /// The node answering to `device` in Universal System Exclusive messages, besides All Call
    /// ([`DeviceId::DEFAULT`] without this).
    #[must_use]
    pub const fn with_device(mut self, device: DeviceId) -> Self {
        self.filter.device = device;
        self
    }

    /// The node reading the messages of `channel` alone. Without this it reads every channel of
    /// its Group, and the last note of any of them takes the voice.
    #[must_use]
    pub const fn with_channel(mut self, channel: MidiChannel) -> Self {
        self.filter.channel = Some(channel);
        self
    }
}

impl<F: Float> Node<F> for NoteToCv {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let mut ports = Ports::new();
        let events = ports.event_input();
        let [gate, trigger, pitch, velocity] =
            [(); 4].map(|()| ports.audio_output(ChannelMap::MONO));
        let processor = NoteToCvProcessor {
            events,
            gate,
            trigger,
            pitch,
            velocity,
            voice: Voice::new(self.mode, self.filter, config.sample_rate()),
            reference: f64::from(self.reference.get()),
            sample_rate: config.sample_rate().get(),
            struck_velocity: 0.0,
            glide: None,
            idle: Idle::new(Tail::None),
        };
        Ok(ports.finish(processor))
    }
}

/// A glide in progress, as an offset from the note's pitch that shrinks to nothing.
#[derive(Clone, Copy, Debug)]
struct Ramp {
    /// Semitones from the note's pitch at the first frame.
    offset: f64,
    /// The output frame the glide starts at.
    start: u64,
    /// Its length in frames.
    frames: f64,
}

impl Ramp {
    /// The offset at output frame `frame`, `None` once the glide has arrived.
    fn offset_at(self, frame: u64) -> Option<f64> {
        let done = (frame - self.start) as f64;
        (done < self.frames).then(|| self.offset * (1.0 - done / self.frames))
    }
}

struct NoteToCvProcessor {
    events: EventInput,
    gate: AudioOutput,
    trigger: AudioOutput,
    pitch: AudioOutput,
    velocity: AudioOutput,
    voice: Voice,
    reference: f64,
    sample_rate: f64,
    struck_velocity: f64,
    glide: Option<Ramp>,
    idle: Idle,
}

impl NoteToCvProcessor {
    /// The ramp of `glide`, which starts at output frame `frame` towards the current note.
    fn ramp(&self, glide: Glide, frame: u64) -> Option<Ramp> {
        let target = self.voice.current()?.pitch();
        Some(Ramp {
            offset: f64::from(glide.from.get()) + glide.from_tune.get() - target,
            start: frame,
            frames: glide.time.get() * self.sample_rate,
        })
    }
}

/// Writes `value` to the frames `from..to` of `port`.
fn fill<F: Float>(io: &mut Io<'_, '_, F>, port: AudioOutput, from: usize, to: usize, value: f64) {
    io.audio_output(port).plane_mut(0)[from..to].fill(F::from_design(value));
}

impl<F: Float> Processor<F> for NoteToCvProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let first = io.output_frame().get();
        let frames = io.block_frames();
        // Whether each output is zero in every frame of the block so far.
        let mut zero = [true; 4];
        let mut at = 0;
        while at < frames.get() {
            let mut attack = false;
            let mut struck = None;
            let frame = first + at as u64;
            self.voice.on_timeout(frame);
            let mut end = events_at(io, self.events, at, |ump| {
                match self.voice.hear(ump, frame, |_| {}) {
                    Some(Heard::Message {
                        struck: Some(note), ..
                    }) => {
                        attack |= note.attack;
                        struck = Some(note);
                    }
                    // What was struck before it in this frame is muted.
                    Some(Heard::SystemMessage) => {
                        (attack, struck, self.glide) = (false, None, None);
                    }
                    Some(Heard::PowerUp) => {
                        (attack, struck, self.glide) = (false, None, None);
                        self.struck_velocity = 0.0;
                    }
                    Some(Heard::Message { struck: None, .. } | Heard::Universal) | None => {}
                }
            });
            // The frame the input has been silent too long at starts a span of its own.
            if let Some(due) = self.voice.deadline_frame() {
                end = end.min(due.saturating_sub(first).try_into().unwrap_or(usize::MAX));
            }
            if let Some(note) = struck {
                self.struck_velocity = Velocity::round_from(note.velocity).get();
                self.glide = note.glide.and_then(|glide| self.ramp(glide, frame));
            }

            let note = self.voice.current();
            let gate = if note.is_some_and(|n| !n.released) {
                1.0
            } else {
                0.0
            };
            let steady = note.map_or(0.0, |n| {
                (n.pitch() + self.voice.bend() - self.reference) / 12.0
            });
            fill(io, self.gate, at, end, gate);
            fill(io, self.velocity, at, end, self.struck_velocity);
            fill(io, self.trigger, at, end, 0.0);
            if attack {
                fill(io, self.trigger, at, at + 1, 1.0);
            }
            zero[0] &= gate == 0.0;
            zero[1] &= !attack;
            zero[3] &= self.struck_velocity == 0.0;

            let mut output = io.audio_output(self.pitch);
            let plane = &mut output.plane_mut(0)[at..end];
            for (i, sample) in plane.iter_mut().enumerate() {
                let offset = self
                    .glide
                    .and_then(|glide| glide.offset_at(frame + i as u64));
                if offset.is_none() {
                    self.glide = None;
                }
                let pitch = steady + offset.unwrap_or(0.0) / 12.0;
                zero[2] &= pitch == 0.0;
                *sample = F::from_design(pitch);
            }
            at = end;
        }

        let outputs = [self.gate, self.trigger, self.pitch, self.velocity];
        for (port, zero) in outputs.into_iter().zip(zero) {
            if zero {
                io.silence_audio_output(port);
            }
        }
        let quiet = zero == [true; 4] && self.glide.is_none();
        if self.idle.rest(quiet, frames, || {}) {
            io.report_idle();
        }
    }
}
