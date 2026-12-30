//! [`PolyToCv`]: the notes of several voices as signals.

use core::num::NonZeroUsize;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_controls::Ports;
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioOutput, Declaration, EventInput, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_ump::Group;
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_units::{Latency, RoundFrom, Tail, Velocity};
use tutti_voice_allocation::{DeviceId, NoteControl, Order, Steal};

use crate::controllers_to_cv::fraction;
use crate::note_to_cv::fill;
use crate::voice::{Expression, Filter, Heard, Ramp, Slots, Struck, Voice, events_at};

/// The most voices a [`PolyToCv`] has: with four outputs each, 64 audio outputs, the most a node
/// can have.
pub const MAX_VOICES: usize = 16;

/// The outputs of one voice.
const SIGNALS: usize = 4;

/// The error of [`PolyToCv::new`]: more voices than [`MAX_VOICES`].
///
/// It holds the number you asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0} voices are more than the {MAX_VOICES} a node has outputs for")]
pub struct TooManyVoices(pub usize);

/// Turns notes into the signals of a synthesizer with several voices.
///
/// Each *voice* plays one note and has its own gate, pitch, velocity and pressure signals, so you
/// can wire one oscillator and envelope to each.
///
/// Which voice plays which note follows the voice allocator. A key struck again releases its
/// earlier note, and pedals act as on any instrument. A voice with no note is used first. When all
/// are busy, the one released longest ago goes, and else one chosen by the node's [`Steal`] rule
/// (the oldest, unless [`with_steal`](Self::with_steal) says otherwise). With [`Steal::Never`] a
/// new note is dropped while every gate is up, and a released voice is free.
///
/// # Ports
///
/// One event input, then four mono outputs for each voice, the first voice's first:
///
/// | Port | Carries |
/// |---|---|
/// | audio output 4v + 0 | gate of voice v: 1 while its note is on |
/// | audio output 4v + 1 | pitch: octaves above the reference note |
/// | audio output 4v + 2 | velocity: 0 to 1 |
/// | audio output 4v + 3 | pressure: how hard the key is pushed after it is down, 0 to 1 |
///
/// The pitch is as in [`NoteToCv`](crate::NoteToCv). The pressure is the note's own (Polyphonic
/// Pressure) and starts at 0. Channel Pressure is not part of it, except in an MPE zone (where
/// each note has a channel of its own).
///
/// A new note on a voice whose gate is 1 drops the gate for that one frame, so that what follows
/// the gate starts again. There is no trigger output.
///
/// # Latency, tail and idle
///
/// No latency and no tail. It rests as [`NoteToCv`](crate::NoteToCv) does, for every voice, and it
/// reads the same [system messages](crate::NoteToCv#system-messages). With [`Steal::Never`], a
/// released voice hears no more per-note messages once another note is struck.
///
/// # Examples
///
/// Two keys, two voices:
///
/// ```
/// use core::num::NonZeroUsize;
/// use tutti_nodes_cv::PolyToCv;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_ump::midi1::{MidiChannel, channel_voice::NoteNumber};
/// # use tutti_ump::midi2::{ChannelVoice, ControlValue, Velocity};
/// # use tutti_ump::{Message, Ump};
/// # use tutti_units::{Frame, Samples};
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// # let packet = |message| Ump::from(Message::midi2(MidiChannel::MIN, message));
/// # let at = |frame, value| tutti_events::Timed { offset: Samples::new(frame), value };
/// # let note_on = |key| packet(ChannelVoice::note_on(NoteNumber::new(key).unwrap(), Velocity::MAX));
///
/// let two = NonZeroUsize::new(2).unwrap();
/// let mut node = PolyToCv::new(two, NoteNumber::new(69).unwrap())?;
/// let mut rig = NodeRig::<f32>::prepare(&mut node, RenderConfig::default())?;
/// let [events] = rig.declaration().event_inputs().indices()?;
/// let [gate_1, pitch_1, _, _, gate_2, pitch_2, _, _] =
///     rig.declaration().audio_outputs().indices()?;
///
/// let mut input = rig.event_input_mut(events).events_mut(Samples::new(64));
/// input.push(at(0, note_on(69)))?;
/// input.push(at(0, note_on(81)))?;
/// rig.run(Samples::new(64), start)?;
///
/// assert_eq!(rig.audio_output(gate_1).plane(0)[0], 1.0);
/// assert_eq!(rig.audio_output(gate_2).plane(0)[0], 1.0);
/// assert_eq!(rig.audio_output(pitch_1).plane(0)[0], 0.0);
/// assert_eq!(rig.audio_output(pitch_2).plane(0)[0], 1.0); // an octave up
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
    /// Creates a node of `voices` voices with `reference` as the note of pitch 0.
    ///
    /// # Errors
    ///
    /// Returns [`TooManyVoices`] if `voices` is more than [`MAX_VOICES`].
    ///
    /// # Examples
    ///
    /// ```
    /// use core::num::NonZeroUsize;
    /// use tutti_nodes_cv::{MAX_VOICES, PolyToCv, TooManyVoices};
    /// use tutti_ump::midi1::channel_voice::NoteNumber;
    ///
    /// let too_many = NonZeroUsize::new(MAX_VOICES + 1).unwrap();
    /// let refused = PolyToCv::new(too_many, NoteNumber::new(69).unwrap());
    /// assert_eq!(refused.err(), Some(TooManyVoices(17)));
    /// ```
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

    /// Returns the node with `steal` as the rule for which sounding voice gives way.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::num::NonZeroUsize;
    /// use tutti_nodes_cv::PolyToCv;
    /// use tutti_ump::midi1::channel_voice::NoteNumber;
    /// use tutti_voice_allocation::{Order, Steal};
    ///
    /// let four = NonZeroUsize::new(4).unwrap();
    /// let node = PolyToCv::new(four, NoteNumber::new(69).unwrap())?.with_steal(Steal::By(Order::Newest));
    /// # Ok::<(), tutti_nodes_cv::TooManyVoices>(())
    /// ```
    #[must_use]
    pub const fn with_steal(mut self, steal: Steal) -> Self {
        self.steal = steal;
        self
    }

    /// Returns the node reading the messages of `group`, instead of the first one.
    ///
    /// See [`NoteToCv::with_group`](crate::NoteToCv::with_group) for an example.
    #[must_use]
    pub const fn with_group(mut self, group: Group) -> Self {
        self.filter.group = group;
        self
    }

    /// Returns the node answering to device number `device`.
    ///
    /// See [`NoteToCv::with_device`](crate::NoteToCv::with_device) for an example.
    #[must_use]
    pub const fn with_device(mut self, device: DeviceId) -> Self {
        self.filter.device = device;
        self
    }

    /// Returns the node reading the messages of `channel` alone, instead of every channel.
    ///
    /// See [`NoteToCv::with_channel`](crate::NoteToCv::with_channel) for an example.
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
            idle: Idle::new(Latency::ZERO, Tail::None),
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
                        Expression::Clear | Expression::Unset(NoteControl::Pressure(_)) => {
                            signals.pressure = 0.0;
                        }
                        Expression::Set(NoteControl::Pressure(value)) => {
                            signals.pressure = fraction(value);
                        }
                        Expression::Set(_) | Expression::Unset(_) => {}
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
