//! [`PolyToCv`]: notes as the gate, pitch, velocity and pressure signals of several voices.

use core::num::NonZeroUsize;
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
use tutti_voice_allocation::{DeviceId, NoteControl, Order, Steal};

use crate::controllers_to_cv::fraction;
use crate::note_to_cv::fill;
use crate::voice::{Expression, Filter, Heard, Ramp, Slots, Struck, Voice, events_at};

/// The most voices a [`PolyToCv`] has: four outputs each are the 64 audio outputs a node may
/// declare.
pub const MAX_VOICES: usize = 16;

/// The outputs of one voice.
const SIGNALS: usize = 4;

/// The error of [`PolyToCv::new`]: more voices than [`MAX_VOICES`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0} voices are more than the {MAX_VOICES} a node has outputs for")]
pub struct TooManyVoices(pub usize);

/// Plays the notes of an event input as the control signals of several voices:
/// `tutti-voice-allocation`'s `VoiceAllocator` with as many voices as the node is made with.
///
/// The ports are one event input and four mono outputs for each voice, the first voice's four
/// first:
///
/// 1. **gate**: 1 while the voice's note is on (its key, or a pedal that keeps it), else 0.
/// 2. **pitch**: octaves above the reference note, with the channel's bend and tuning, the
///    note's per-note pitch and the glide. It stays where it was after the gate falls.
/// 3. **velocity**: the note's, `0..=1`, kept until the voice's next note.
/// 4. **pressure**: the note's Polyphonic Pressure, `0..=1`, 0 at a new note until its number
///    is told one. Channel Pressure is not part of it, but in an MPE zone, where the
///    allocator's per-note pressure is the Member and Manager Channels' together.
///
/// Every output changes at the frame of the event that changes it, with one exception: a new
/// note on a voice whose gate is 1 gives the gate 0 for that one frame and 1 from the next, so
/// that what follows the gate attacks again. The node has no trigger output.
///
/// Which voice plays which note is the allocator's: a key struck again releases the earlier
/// note of it, the pedals and Portamento Control act as they do on any instrument, and when
/// every voice is taken, the one released longest ago gives way, else one by the node's
/// [`Steal`] rule (the oldest, unless [`with_steal`](Self::with_steal) says otherwise). A voice
/// that plays no note yet is used first. Under [`Steal::Never`] a new note is dropped while
/// every gate is up, a released voice is free, and its note hears no later per-note message once
/// another note is struck.
///
/// The node reads the system messages of its Group as [`NoteToCv`](crate::NoteToCv) does, for
/// every voice. It reports idle while no glide runs, naming each output
/// that is not zero, and, with such an output, while no time of Active Sensing runs.
///
/// ```
/// use core::num::NonZeroUsize;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_midi_nodes_cv::PolyToCv;
/// use tutti_ump::midi1::channel_voice::NoteNumber;
///
/// let a4 = NoteNumber::new(69).unwrap();
/// let mut node = PolyToCv::new(NonZeroUsize::new(4).unwrap(), a4)?;
/// let (declaration, _processor) = prepare_alone::<f32>(&mut node, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_outputs().len(), 16);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Copy, Debug)]
pub struct PolyToCv {
    voices: NonZeroUsize,
    reference: NoteNumber,
    steal: Steal,
    filter: Filter,
}

impl PolyToCv {
    /// A node of `voices` voices with `reference` as the note of pitch 0.
    ///
    /// # Errors
    ///
    /// [`TooManyVoices`] past [`MAX_VOICES`].
    pub fn new(voices: NonZeroUsize, reference: NoteNumber) -> Result<Self, TooManyVoices> {
        if voices.get() > MAX_VOICES {
            return Err(TooManyVoices(voices.get()));
        }
        Ok(Self {
            voices,
            reference,
            steal: Steal::By(Order::Oldest),
            filter: Filter::default(),
        })
    }

    /// The node with `steal` as the rule for which sounding voice gives way.
    #[must_use]
    pub const fn with_steal(mut self, steal: Steal) -> Self {
        self.steal = steal;
        self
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
    /// its Group.
    #[must_use]
    pub const fn with_channel(mut self, channel: MidiChannel) -> Self {
        self.filter.channel = Some(channel);
        self
    }
}

impl<F: Float> Node<F> for PolyToCv {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let mut ports = Ports::new();
        let events = ports.event_input();
        let voices = (0..self.voices.get())
            .map(|_| Signals {
                outputs: [(); SIGNALS].map(|()| ports.audio_output(ChannelMap::MONO)),
                velocity: 0.0,
                pressure: 0.0,
                glide: None,
                up: false,
            })
            .collect();
        let processor = PolyToCvProcessor {
            events,
            voices,
            voice: Voice::polyphonic(self.voices, self.steal, self.filter, config.sample_rate()),
            reference: f64::from(self.reference.get()),
            sample_rate: config.sample_rate().get(),
            idle: Idle::new(Tail::None),
        };
        Ok(ports.finish(processor))
    }
}

/// What one voice gives.
struct Signals {
    /// Gate, pitch, velocity and pressure.
    outputs: [AudioOutput; SIGNALS],
    velocity: f64,
    pressure: f64,
    glide: Option<Ramp>,
    /// Whether the gate was 1 in the last frame written.
    up: bool,
}

struct PolyToCvProcessor {
    events: EventInput,
    voices: Vec<Signals>,
    voice: Voice<Slots>,
    reference: f64,
    sample_rate: f64,
    idle: Idle,
}

impl<F: Float> Processor<F> for PolyToCvProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let first = io.output_frame().get();
        let frames = io.block_frames();
        let Self {
            events,
            voices,
            voice,
            reference,
            sample_rate,
            idle,
        } = self;
        // Whether each output is zero in every frame of the block so far.
        let mut zero = [[true; SIGNALS]; MAX_VOICES];
        let mut at = 0;
        while at < frames.get() {
            let mut struck: [Option<Struck>; MAX_VOICES] = [None; MAX_VOICES];
            let frame = first + at as u64;
            voice.on_timeout(frame);
            let mut end = events_at(io, *events, at, |ump| {
                let heard = voice.hear(ump, frame, |index, expression| {
                    let Some(signals) = voices.get_mut(index) else {
                        return;
                    };
                    match expression {
                        Expression::Clear => signals.pressure = 0.0,
                        Expression::Set(NoteControl::Pressure(value)) => {
                            signals.pressure = fraction(value);
                        }
                        Expression::Set(_) => {}
                    }
                });
                match heard {
                    Some(Heard::Message {
                        struck: Some(note), ..
                    }) => {
                        // An attack is not undone by a move to another key in the same frame.
                        let attack = struck[note.voice].is_some_and(|before| before.attack);
                        struck[note.voice] = Some(Struck {
                            attack: attack || note.attack,
                            ..note
                        });
                    }
                    Some(heard @ (Heard::SystemMessage | Heard::PowerUp)) => {
                        // What was struck before it in this frame is muted.
                        struck = [None; MAX_VOICES];
                        for signals in voices.iter_mut() {
                            signals.glide = None;
                            if matches!(heard, Heard::PowerUp) {
                                signals.velocity = 0.0;
                            }
                        }
                    }
                    Some(Heard::Message { struck: None, .. } | Heard::Universal) | None => {}
                }
            });
            // The frame the input has been silent too long at starts a span of its own.
            if let Some(due) = voice.deadline_frame() {
                end = end.min(due.saturating_sub(first).try_into().unwrap_or(usize::MAX));
            }

            for (index, (signals, zero)) in voices.iter_mut().zip(&mut zero).enumerate() {
                let note = voice.note(index);
                if let Some(struck) = struck[index] {
                    signals.velocity = Velocity::round_from(struck.velocity).get();
                    signals.glide = struck
                        .glide
                        .zip(note)
                        .map(|(glide, note)| Ramp::new(glide, note, frame, *sample_rate));
                }
                let on = note.is_some_and(|note| !note.released);
                let again = on && signals.up && struck[index].is_some_and(|struck| struck.attack);
                signals.up = on;
                let [gate, pitch, velocity, pressure] = signals.outputs;
                fill(io, gate, at, end, f64::from(u8::from(on)));
                if again {
                    fill(io, gate, at, at + 1, 0.0);
                }
                fill(io, velocity, at, end, signals.velocity);
                fill(io, pressure, at, end, signals.pressure);
                // A gate that drops for its one frame is 1 elsewhere in the span, or in the
                // frames after it.
                zero[0] &= !on || (again && end == at + 1);
                zero[2] &= signals.velocity == 0.0;
                zero[3] &= signals.pressure == 0.0;

                let steady = note.map_or(0.0, |note| {
                    (note.pitch() + voice.note_bend(note) - *reference) / 12.0
                });
                let mut output = io.audio_output(pitch);
                for (i, sample) in output.plane_mut(0)[at..end].iter_mut().enumerate() {
                    let offset = signals
                        .glide
                        .and_then(|glide| glide.offset_at(frame + i as u64));
                    if offset.is_none() {
                        signals.glide = None;
                    }
                    let pitch = steady + offset.unwrap_or(0.0) / 12.0;
                    zero[1] &= pitch == 0.0;
                    *sample = F::from_design(pitch);
                }
            }
            at = end;
        }

        let mut silent = true;
        let mut steady = true;
        for (signals, zero) in voices.iter().zip(zero) {
            for (port, zero) in signals.outputs.into_iter().zip(zero) {
                if zero {
                    io.silence_audio_output(port);
                }
                silent &= zero;
            }
            silent &= !signals.up;
            steady &= signals.glide.is_none();
        }
        // Outputs that hold a value other than zero stay only while no time is waited for: Active
        // Sensing turns the voices off at its frame, which a skipped node would not reach.
        let quiet = steady && (silent || voice.deadline_frame().is_none());
        if idle.rest(quiet, frames, || {}) {
            for (index, signals) in voices.iter().enumerate() {
                let note = voice.note(index);
                let pitch = note.map_or(0.0, |note| {
                    (note.pitch() + voice.note_bend(note) - *reference) / 12.0
                });
                // What the loop above writes with no glide, so the same bits.
                let values = [
                    f64::from(u8::from(signals.up)),
                    pitch + 0.0,
                    signals.velocity,
                    signals.pressure,
                ];
                for (port, value) in signals.outputs.into_iter().zip(values) {
                    io.rest_audio(port, 0, F::from_design(value));
                }
            }
            io.report_idle();
        }
    }
}
