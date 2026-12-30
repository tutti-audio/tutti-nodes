//! [`ControllersToCv`]: knobs, wheels and pressure as signals.

use tutti_buffers::{ChannelMap, Float};
use tutti_general_midi::pan;
use tutti_graph_controls::Ports;
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioOutput, Declaration, EventInput, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_midi_receiver::{ChannelItem, ChannelValue};
use tutti_ump::Group;
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi2::{ControlValue, RegisteredPerNoteController};
use tutti_ump::translation::is_ignored_by_midi2_receivers;
use tutti_units::{Latency, Normalized, RoundFrom, Tail};
use tutti_voice_allocation::{Changes, ChannelSettings, DeviceId, Mode, NoteControl};

use crate::voice::{Expression, Filter, Heard, Voice, events_at};

/// What one output of a [`ControllersToCv`] follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Signal {
    /// A *controller* (a numbered knob, slider or pedal; MIDI's Control Change), 0 to 1.
    ///
    /// Modulation (1), volume (7), expression (11) and pan (10, -1 to 1 by RP-036) start at General
    /// MIDI's defaults, take their fine-control partner and keep the full resolution their messages
    /// carried. Any other controller is 0 until it is sent.
    Controller(ControllerNumber),
    /// The pitch wheel and tuning of the channel, plus the device's master tuning, in octaves.
    ///
    /// The wheel's range is the one the channel set (Registered Parameter 0).
    PitchBend,
    /// Channel Pressure: how hard keys are pushed after they are down, for the whole channel, 0 to
    /// 1.
    ChannelPressure,
    /// Polyphonic Pressure of the note playing: the same, for that key alone, 0 to 1.
    NotePressure,
    /// A numbered MIDI 2.0 controller of the note playing (Registered Per-Note Controller), 0 to 1.
    NoteController(RegisteredPerNoteController),
    /// A free MIDI 2.0 controller of the note playing (Assignable Per-Note Controller), by its
    /// number, 0 to 1.
    NoteAssignable(u8),
}

/// A [`Signal`] that no message could move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error, Hash)]
pub enum SignalError {
    /// The controller carries no value of its own.
    ///
    /// Controllers 0, 6, 32, 38 and 98 to 101 are parts of a longer message, and 120 to 127 are
    /// commands to the channel.
    #[error("controller {} carries no value", .0.get())]
    NotAValue(ControllerNumber),
    /// Registered Per-Note Controller 3 is a pitch: use [`NoteToCv`](crate::NoteToCv) for it.
    #[error("the per-note pitch is NoteToCv's")]
    Pitch,
}

/// Turns knobs, wheels and pressure into signals, one mono output for each [`Signal`].
///
/// The outputs are in the order you gave. Each changes at the frame of its message and stays
/// there: nothing is smoothed, so follow it with a smoother if a step would click.
///
/// A *per-note* signal follows the note that a [`NoteToCv`](crate::NoteToCv) on the same Group and
/// channel plays or played last. It returns to 0 at a new note and then takes what that note was
/// told. Reset All Controllers returns what RP-015 names.
///
/// Without [`with_channel`](Self::with_channel), a message on any channel moves its output, and the
/// last one stays.
///
/// # Ports
///
/// One event input, then one mono audio output for each signal.
///
/// # Latency, tail and idle
///
/// No latency and no tail. It rests while no value moves, and names each output that is not zero
/// ([`Io::rest_audio`](tutti_graph_node::Io::rest_audio)). With such an output it does not rest
/// while Active Sensing is counting time.
///
/// # System messages
///
/// - **Universal System Exclusive** to its device number or to all devices: master tuning moves
///   [`Signal::PitchBend`]. A tuning dump request gets no answer, and Master Volume and Balance
///   move no signal.
/// - **General MIDI System On and Off**, and **System Reset**, return every output to what a new
///   node has.
/// - **Active Sensing**: once one has arrived, more than 330 ms with no message of the Group
///   releases the note and lifts the pedals (MIDI 1.0 p.32), so no earlier key is returned to.
///   The outputs stay. Time is counted in output frames.
///
/// # Examples
///
/// Controller 74, "brightness", at full:
///
/// ```
/// use tutti_nodes_cv::{ControllersToCv, Signal};
/// use tutti_ump::midi1::control_change::ControllerNumber;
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
/// let brightness = ControllerNumber::new(74).unwrap();
/// let mut node = ControllersToCv::new([Signal::Controller(brightness)])?;
/// let mut rig = NodeRig::<f32>::prepare(&mut node, RenderConfig::default())?;
/// let [events] = rig.declaration().event_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
///
/// let turn = packet(ChannelVoice::control_change(brightness, ControlValue::MAX));
/// rig.event_input_mut(events).events_mut(Samples::new(64)).push(at(8, turn))?;
/// rig.run(Samples::new(64), start)?;
///
/// assert_eq!(rig.audio_output(out).plane(0)[7], 0.0);
/// assert_eq!(rig.audio_output(out).plane(0)[8], 1.0);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug)]
pub struct ControllersToCv {
    signals: Vec<Signal>,
    filter: Filter,
}

impl ControllersToCv {
    /// Creates a node with one output for each of `signals`.
    ///
    /// # Errors
    ///
    /// Returns [`SignalError`] for a signal that no message could move.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_cv::{ControllersToCv, Signal, SignalError};
    /// use tutti_ump::midi1::control_change::ControllerNumber;
    ///
    /// // Controller 6 is Data Entry, part of a longer message.
    /// let data_entry = ControllerNumber::new(6).unwrap();
    /// let refused = ControllersToCv::new([Signal::Controller(data_entry)]);
    /// assert_eq!(refused.err(), Some(SignalError::NotAValue(data_entry)));
    /// ```
    pub fn new(signals: impl IntoIterator<Item = Signal>) -> Result<Self, SignalError> {
        let signals: Vec<_> = signals.into_iter().collect();
        for &signal in &signals {
            match signal {
                Signal::Controller(number)
                    if is_ignored_by_midi2_receivers(number) || number.is_channel_mode() =>
                {
                    return Err(SignalError::NotAValue(number));
                }
                Signal::NoteController(RegisteredPerNoteController::Pitch7_25) => {
                    return Err(SignalError::Pitch);
                }
                _ => {}
            }
        }
        Ok(Self {
            signals,
            filter: Filter::default(),
        })
    }

    /// Returns the node reading the messages of `group`, instead of the first one.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_cv::{ControllersToCv, Signal};
    /// use tutti_ump::Group;
    ///
    /// let node = ControllersToCv::new([Signal::PitchBend])?.with_group(Group::new(1).unwrap());
    /// # Ok::<(), tutti_nodes_cv::SignalError>(())
    /// ```
    #[must_use]
    pub fn with_group(mut self, group: Group) -> Self {
        self.filter.group = group;
        self
    }

    /// Returns the node answering to device number `device`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_cv::{ControllersToCv, Signal};
    /// use tutti_voice_allocation::DeviceId;
    ///
    /// let node = ControllersToCv::new([Signal::PitchBend])?.with_device(DeviceId::new(3).unwrap());
    /// # Ok::<(), tutti_nodes_cv::SignalError>(())
    /// ```
    #[must_use]
    pub fn with_device(mut self, device: DeviceId) -> Self {
        self.filter.device = device;
        self
    }

    /// Returns the node reading the messages of `channel` alone.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_cv::{ControllersToCv, Signal};
    /// use tutti_ump::midi1::MidiChannel;
    ///
    /// let node = ControllersToCv::new([Signal::PitchBend])?.with_channel(MidiChannel::MIN);
    /// # Ok::<(), tutti_nodes_cv::SignalError>(())
    /// ```
    #[must_use]
    pub fn with_channel(mut self, channel: MidiChannel) -> Self {
        self.filter.channel = Some(channel);
        self
    }
}

/// The value of `signal` in a channel's settings, for the signals that have a default of their
/// own.
fn kept(signal: Signal, settings: &ChannelSettings) -> Option<f64> {
    match signal {
        Signal::Controller(ControllerNumber::MODULATION_WHEEL) => Some(settings.modulation().get()),
        Signal::Controller(ControllerNumber::CHANNEL_VOLUME) => Some(settings.volume().get()),
        Signal::Controller(ControllerNumber::EXPRESSION) => Some(settings.expression().get()),
        Signal::Controller(ControllerNumber::PAN) => {
            Some(pan::stereo_position_from_steps(settings.pan_steps()).get())
        }
        Signal::ChannelPressure => Some(settings.pressure().get()),
        _ => None,
    }
}

pub(crate) fn fraction(value: ControlValue) -> f64 {
    Normalized::round_from(value).get()
}

/// The value a new node gives `signal`, in a channel whose settings are `settings`.
fn initial(signal: Signal, settings: &ChannelSettings) -> f64 {
    kept(signal, settings).unwrap_or(0.0)
}

/// Whether `changes` moved [`Signal::PitchBend`] to the pitch of `channel`, the last message's.
fn bends(changes: &Changes, channel: MidiChannel) -> bool {
    let items = changes.general_midi.universal.base.items;
    changes.reset.contains(channel)
        || [
            ChannelValue::PitchBend,
            ChannelValue::PitchBendSensitivity,
            ChannelValue::FineTuning,
            ChannelValue::CoarseTuning,
        ]
        .into_iter()
        .any(|value| items.contains(ChannelItem::Value(value)))
}

/// The value `signal` takes from the last message, of `channel`, `None` if the message did not
/// move it or it is the pitch bend ([`bends`]). `current` is the channel the output's value is of.
fn moved(signal: Signal, voice: &Voice, channel: MidiChannel, current: MidiChannel) -> Option<f64> {
    let changes = voice.changes();
    let told = changes.general_midi.universal.base;
    let moved = match signal {
        Signal::Controller(number) => {
            told.controllers.contains(number)
                || number
                    .lsb()
                    .is_some_and(|lsb| told.controllers.contains(lsb))
        }
        Signal::ChannelPressure => told
            .items
            .contains(ChannelItem::Value(ChannelValue::Pressure)),
        Signal::PitchBend
        | Signal::NotePressure
        | Signal::NoteController(_)
        | Signal::NoteAssignable(_) => false,
    };
    if moved || (changes.reset.contains(channel) && has_value(signal, voice.channel(channel))) {
        return acting(signal, voice, channel);
    }
    // A cleared channel has no value of a controller: the output that showed one of it is as new.
    (changes.reset.contains(channel) && channel == current).then_some(0.0)
}

/// Whether `signal` has a value in `settings` without a message that sends it: a default of its
/// own, or a controller the channel has received. A new output is 0, and the start its settings
/// hold for a controller nobody sent is not to move it.
fn has_value(signal: Signal, settings: &ChannelSettings) -> bool {
    match signal {
        Signal::Controller(number) => {
            kept(signal, settings).is_some()
                || [Some(number), number.lsb()]
                    .into_iter()
                    .flatten()
                    .any(|number| settings.last_received(number).is_some())
        }
        _ => true,
    }
}

/// The value `signal` has in `channel` as its settings act, `None` for a signal that is not a
/// channel's setting or is the pitch bend ([`bends`]).
fn acting(signal: Signal, voice: &Voice, channel: MidiChannel) -> Option<f64> {
    // A controller that Controller Destination Setting routes reads its start (General MIDI 2
    // section 4.6.2).
    kept(signal, &voice.acting_channel(channel)).or_else(|| match signal {
        Signal::Controller(number) => Some(fraction(voice.acting_controller(channel, number))),
        _ => None,
    })
}

/// One output and where it stands.
#[derive(Clone, Copy, Debug)]
struct Output {
    signal: Signal,
    port: AudioOutput,
    value: f64,
    /// The channel the value is of: the last that moved it.
    channel: MidiChannel,
    /// Whether it is zero in every frame of the block so far.
    zero: bool,
}

impl Output {
    /// Takes the value `heard` gives the signal, if it gives one. `start` is the channel a new
    /// node's values are of. A per-note signal is moved by [`express`](Self::express).
    fn follow(&mut self, heard: Heard, voice: &Voice, start: MidiChannel) {
        match heard {
            Heard::Message { channel, .. } => {
                if self.signal == Signal::PitchBend {
                    if bends(&voice.changes(), channel) {
                        self.channel = channel;
                    }
                } else if let Some(value) = moved(self.signal, voice, channel, self.channel) {
                    self.channel = channel;
                    self.value = value;
                }
            }
            // Routing a controller, or the routing leaving it, moves what it acts at.
            Heard::Universal => {
                let routes = voice.changes().general_midi.universal.routes;
                if matches!(self.signal, Signal::Controller(_))
                    && routes.contains(self.channel)
                    && has_value(self.signal, voice.channel(self.channel))
                    && let Some(value) = acting(self.signal, voice, self.channel)
                {
                    self.value = value;
                }
            }
            Heard::SystemMessage | Heard::PowerUp => {
                self.channel = start;
                self.value = initial(self.signal, voice.channel(start));
            }
        }
        // Read after any message: the Master Tuning and a channel's role move it too.
        if self.signal == Signal::PitchBend {
            self.value = voice.channel_bend(self.channel) / 12.0;
        }
    }

    /// Takes the value of what a silent input lifted, such as the damper, in the output's
    /// channel.
    fn silenced(&mut self, voice: &Voice) {
        if let Some(value) = moved(self.signal, voice, self.channel, self.channel) {
            self.value = value;
        }
    }

    fn express(&mut self, expression: Expression) {
        let per_note = matches!(
            self.signal,
            Signal::NotePressure | Signal::NoteController(_) | Signal::NoteAssignable(_)
        );
        if !per_note {
            return;
        }
        match expression {
            Expression::Clear => self.value = 0.0,
            Expression::Set(control) => match (self.signal, control) {
                (Signal::NotePressure, NoteControl::Pressure(value)) => {
                    self.value = fraction(value);
                }
                (Signal::NoteController(own), NoteControl::Registered(number, value))
                    if own == number =>
                {
                    self.value = fraction(value);
                }
                (Signal::NoteAssignable(own), NoteControl::Assignable(index, value))
                    if own == index =>
                {
                    self.value = fraction(value);
                }
                _ => {}
            },
            Expression::Unset(control) => {
                let of_this = match (self.signal, control) {
                    (Signal::NotePressure, NoteControl::Pressure(_)) => true,
                    (Signal::NoteController(own), NoteControl::Registered(number, _)) => {
                        own == number
                    }
                    (Signal::NoteAssignable(own), NoteControl::Assignable(index, _)) => {
                        own == index
                    }
                    _ => false,
                };
                if of_this {
                    self.value = 0.0;
                }
            }
        }
    }
}

impl<F: Float> Node<F> for ControllersToCv {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let events = ports.event_input();
        // The per-note signals follow one note, the latest, which mono and legato agree on.
        let voice = Voice::new(Mode::Mono, self.filter, cx.config().sample_rate());
        let channel = self.filter.channel.unwrap_or(MidiChannel::MIN);
        let outputs = self
            .signals
            .iter()
            .map(|&signal| Output {
                signal,
                port: ports.audio_output(ChannelMap::MONO),
                value: initial(signal, voice.channel(channel)),
                channel,
                zero: true,
            })
            .collect();
        let processor = ControllersToCvProcessor {
            events,
            channel,
            voice,
            outputs,
            idle: Idle::new(Latency::ZERO, Tail::None),
        };
        Ok(ports.finish(processor))
    }
}

struct ControllersToCvProcessor {
    events: EventInput,
    /// The channel a new node's values are of.
    channel: MidiChannel,
    voice: Voice,
    outputs: Box<[Output]>,
    idle: Idle,
}

impl<F: Float> Processor<F> for ControllersToCvProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let frames = io.block_frames();
        for output in &mut self.outputs {
            output.zero = true;
        }
        let first = io.output_frame().get();
        let mut at = 0;
        while at < frames.get() {
            let frame = first + at as u64;
            if self.voice.on_timeout(frame) {
                for output in &mut self.outputs {
                    output.silenced(&self.voice);
                }
            }
            let (voice, outputs, start) = (&mut self.voice, &mut self.outputs, self.channel);
            let mut end = events_at(io, self.events, at, |ump| {
                let heard = voice.hear(ump, frame, |_, expression| {
                    for output in outputs.iter_mut() {
                        output.express(expression);
                    }
                });
                if let Some(heard) = heard {
                    for output in outputs.iter_mut() {
                        output.follow(heard, voice, start);
                    }
                }
            });
            // The frame the input has been silent too long at starts a span of its own.
            if let Some(due) = self.voice.deadline_frame() {
                end = end.min(due.saturating_sub(first).try_into().unwrap_or(usize::MAX));
            }
            for output in &mut self.outputs {
                io.audio_output(output.port).plane_mut(0)[at..end]
                    .fill(F::from_design(output.value));
                output.zero &= output.value == 0.0;
            }
            at = end;
        }

        let mut silent = true;
        for output in &self.outputs {
            if output.zero {
                io.silence_audio_output(output.port);
            }
            silent &= output.zero;
        }
        // Outputs that hold a value other than zero stay only while no time is waited for: Active
        // Sensing resets what it turns off at its frame, which a skipped node would not reach.
        let quiet = silent || self.voice.deadline_frame().is_none();
        if self.idle.rest(quiet, frames, || {}) {
            for output in &self.outputs {
                io.rest_audio(output.port, 0, F::from_design(output.value));
            }
            io.report_idle();
        }
    }
}
