//! [`ControllersToCv`]: controllers, bend, pressure and per-note expression as signals.

use tutti_buffers::{ChannelMap, Float};
use tutti_general_midi::pan;
use tutti_graph_node::{
    AudioOutput, Declaration, EventInput, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::Ports;
use tutti_nodes_idle::Idle;
use tutti_ump::Group;
use tutti_ump::controller_state::ControllerState;
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi1::control_change::{ChannelState, ControllerNumber, StateValue};
use tutti_ump::midi2::{ChannelVoice, ControlValue, RegisteredPerNoteController};
use tutti_ump::translation::is_ignored_by_midi2_receivers;
use tutti_units::{Normalized, RoundFrom, Tail};
use tutti_voice_allocation::{DeviceId, Mode, NoteControl};

use crate::voice::{Expression, Filter, Heard, Voice, events_at};

/// What one output of a [`ControllersToCv`] follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Signal {
    /// A Control Change of the channel, `0..=1`.
    ///
    /// Modulation (1), Channel Volume (7), Expression (11) and Pan (10, `-1..=1` by RP-036) are
    /// read from the channel's `ControllerState`: they start at General MIDI's defaults, take
    /// their LSB controller, and keep the resolution their messages carried, the 32 bits of a
    /// MIDI 2.0 value. Any other controller is 0 until sent, then its value over full scale.
    Controller(ControllerNumber),
    /// The channel's pitch bend and channel tuning and the device's Master Tuning, in octaves,
    /// the bend over the range RPN 0 gives.
    PitchBend,
    /// Channel Pressure, `0..=1`.
    ChannelPressure,
    /// Polyphonic Pressure of the note playing, `0..=1`.
    NotePressure,
    /// A Registered Per-Note Controller of the note playing, `0..=1`.
    NoteController(RegisteredPerNoteController),
    /// An Assignable Per-Note Controller of the note playing, by its index, `0..=1`.
    NoteAssignable(u8),
}

/// A [`Signal`] that no message could move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error, Hash)]
pub enum SignalError {
    /// The controller carries no value of its own: part of a parameter or bank sequence (0, 6,
    /// 32, 38, 98 to 101), or a Channel Mode message (120 to 127).
    #[error("controller {} carries no value", .0.get())]
    NotAValue(ControllerNumber),
    /// Registered Per-Note Controller 3 is a pitch, which `NoteToCv` plays.
    #[error("the per-note pitch is NoteToCv's")]
    Pitch,
}

/// Plays the controllers of an event input as signals, one mono output for each [`Signal`], in the
/// order given.
///
/// Each output changes at the frame of the message that changes it and stays there; nothing is
/// smoothed. A per-note signal is of the note a [`NoteToCv`](crate::NoteToCv) on the same Group
/// and channel plays, or played last. It goes back to 0 at a new note, then takes what the new
/// note's number was told. Reset All Controllers returns what RP-015 names.
///
/// Without a channel, a message of any channel of the Group moves its output, and the last one
/// stands.
///
/// The node reports idle while no value moves, naming each output that is not zero
/// ([`Io::rest_audio`](tutti_graph_node::Io::rest_audio)), and, with such an output, while no time of
/// Active Sensing runs.
///
/// # System messages
///
/// The messages of the node's Group beside the channel's, whatever its channel:
///
/// - **Universal System Exclusive** to its device ID or to all devices, as the allocator's
///   `apply_universal` reads it: Master Fine and Coarse Tuning move [`Signal::PitchBend`]. A
///   Bulk Tuning Dump Request is not answered, and Master Volume and Balance move no signal.
/// - **GM System On, Level 2 System On and GM System Off**, and **System Reset**, return every
///   output to what a new node has.
/// - **Active Sensing**: after one, more than 330 ms with no message of the Group releases the
///   note and lifts the pedals (MIDI 1.0 p.32), so no key is returned to afterwards. The
///   outputs stay. The time is that of the output frames at the graph's sample rate.
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_nodes_cv::{ControllersToCv, Signal};
/// use tutti_ump::midi1::control_change::ControllerNumber;
///
/// let brightness = ControllerNumber::new(74).unwrap();
/// let mut node = ControllersToCv::new([Signal::Controller(brightness), Signal::PitchBend])?;
/// let (declaration, _processor) = prepare_alone::<f32>(&mut node, &RenderConfig::default())?;
/// assert_eq!(declaration.audio_outputs().len(), 2);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug)]
pub struct ControllersToCv {
    signals: Vec<Signal>,
    filter: Filter,
}

impl ControllersToCv {
    /// A node with one output for each of `signals`.
    ///
    /// # Errors
    ///
    /// [`SignalError`] for a signal no message could move.
    pub fn new(signals: impl IntoIterator<Item = Signal>) -> Result<Self, SignalError> {
        let signals: Vec<_> = signals.into_iter().collect();
        for &signal in &signals {
            match signal {
                Signal::Controller(number)
                    if is_ignored_by_midi2_receivers(number)
                        || number.get() >= ControllerNumber::ALL_SOUND_OFF.get() =>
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

    /// The node reading the messages of `group` (the first Group without this).
    #[must_use]
    pub fn with_group(mut self, group: Group) -> Self {
        self.filter.group = group;
        self
    }

    /// The node answering to `device` in Universal System Exclusive messages, besides All Call
    /// ([`DeviceId::DEFAULT`] without this).
    #[must_use]
    pub fn with_device(mut self, device: DeviceId) -> Self {
        self.filter.device = device;
        self
    }

    /// The node reading the messages of `channel` alone.
    #[must_use]
    pub fn with_channel(mut self, channel: MidiChannel) -> Self {
        self.filter.channel = Some(channel);
        self
    }
}

/// The value of `signal` in a channel's state, for the signals the state keeps.
fn kept(signal: Signal, state: &ControllerState) -> Option<f64> {
    match signal {
        Signal::Controller(ControllerNumber::MODULATION_WHEEL) => Some(state.modulation().get()),
        Signal::Controller(ControllerNumber::CHANNEL_VOLUME) => Some(state.volume().get()),
        Signal::Controller(ControllerNumber::EXPRESSION) => Some(state.expression().get()),
        Signal::Controller(ControllerNumber::PAN) => {
            Some(pan::stereo_position_from_steps(state.pan_steps()).get())
        }
        Signal::ChannelPressure => Some(state.pressure().get()),
        _ => None,
    }
}

pub(crate) fn fraction(value: ControlValue) -> f64 {
    Normalized::round_from(value).get()
}

/// The value Reset All Controllers gives controller `number`, if RP-015 names it.
fn reset_value(number: ControllerNumber) -> Option<f64> {
    ChannelState::RESET_ALL_CONTROLLERS
        .into_iter()
        .find_map(|state| match state.reset_value() {
            Some(StateValue::Controller { controller, value }) if controller == number => {
                Some(fraction(ControlValue::from(value)))
            }
            _ => None,
        })
}

/// The value a new node gives `signal`, in a channel whose state is `state`.
fn initial(signal: Signal, state: &ControllerState) -> f64 {
    kept(signal, state).unwrap_or(0.0)
}

/// Whether a channel voice message moves [`Signal::PitchBend`] to its channel's pitch.
fn bends(message: ChannelVoice) -> bool {
    match message {
        ChannelVoice::PitchBend(_)
        | ChannelVoice::RegisteredController { .. }
        | ChannelVoice::RelativeRegisteredController { .. } => true,
        ChannelVoice::ControlChange { controller, .. } => {
            controller == ControllerNumber::RESET_ALL_CONTROLLERS
        }
        _ => false,
    }
}

/// The value `signal` takes from a channel voice message, `None` if the message does not move it
/// or it is the pitch bend ([`bends`]).
/// `state` is the message's channel's, after it.
fn moved(signal: Signal, message: ChannelVoice, state: &ControllerState) -> Option<f64> {
    let reset = matches!(
        message,
        ChannelVoice::ControlChange { controller, .. }
            if controller == ControllerNumber::RESET_ALL_CONTROLLERS
    );
    match signal {
        Signal::Controller(number) => match (kept(signal, state), message) {
            (Some(now), ChannelVoice::ControlChange { controller, .. }) => {
                (reset || controller == number || number.lsb() == Some(controller)).then_some(now)
            }
            (None, ChannelVoice::ControlChange { controller, value }) if controller == number => {
                Some(fraction(value))
            }
            (None, _) if reset => reset_value(number),
            _ => None,
        },
        Signal::ChannelPressure => kept(signal, state)
            .filter(|_| reset || matches!(message, ChannelVoice::ChannelPressure(_))),
        Signal::PitchBend
        | Signal::NotePressure
        | Signal::NoteController(_)
        | Signal::NoteAssignable(_) => None,
    }
}

/// One output and where it stands.
#[derive(Clone, Copy, Debug)]
struct Output {
    signal: Signal,
    port: AudioOutput,
    value: f64,
    /// The channel a [`Signal::PitchBend`] is of: the last that moved it.
    channel: MidiChannel,
    /// Whether it is zero in every frame of the block so far.
    zero: bool,
}

impl Output {
    /// Takes the value `heard` gives the signal, if it gives one. `start` is the channel a new
    /// node's values are of. A per-note signal is moved by [`express`](Self::express).
    fn follow(&mut self, heard: Heard, voice: &Voice, start: MidiChannel) {
        match heard {
            Heard::Message {
                channel, message, ..
            } => {
                if self.signal == Signal::PitchBend {
                    if bends(message) {
                        self.channel = channel;
                    }
                } else if let Some(value) = moved(self.signal, message, voice.channel(channel)) {
                    self.value = value;
                }
            }
            Heard::Universal => {}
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
        let start = voice.channel(channel);
        let outputs = self
            .signals
            .iter()
            .map(|&signal| Output {
                signal,
                port: ports.audio_output(ChannelMap::MONO),
                value: initial(signal, start),
                channel,
                zero: true,
            })
            .collect();
        let processor = ControllersToCvProcessor {
            events,
            channel,
            voice,
            outputs,
            idle: Idle::new(Tail::None),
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
            self.voice.on_timeout(frame);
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
