//! [`ControllersToCv`]: controllers, bend, pressure and per-note expression as signals.

use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::{
    AudioOutput, Declaration, EventInput, Io, Node, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_control::Ports;
use tutti_nodes_idle::Idle;
use tutti_ump::Group;
use tutti_ump::controller_state::ControllerState;
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi1::control_change::{ChannelState, ControllerNumber, StateValue};
use tutti_ump::midi1::parameter_number::DataStep;
use tutti_ump::midi2::{ChannelVoice, ControlValue, RegisteredPerNoteController};
use tutti_ump::translation::is_ignored_by_midi2_receivers;
use tutti_units::{Normalized, RoundFrom, Tail};
use tutti_voicing::{Mode, NoteControl};

use crate::voice::{Expression, Filter, Heard, Voice, events_at};

/// What one output of a [`ControllersToCv`] follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    /// A Control Change of the channel, `0..=1`.
    ///
    /// Modulation (1), Channel Volume (7), Expression (11) and Pan (10, `-1..=1` by RP-036) are
    /// read from the channel's `ControllerState`: they start at General MIDI's defaults, take
    /// their LSB controller, and keep the resolution their messages carried, the 32 bits of a
    /// MIDI 2.0 value. Any other controller is 0 until sent, then its value over full scale.
    Controller(ControllerNumber),
    /// The channel's pitch bend and channel tuning, in octaves, over the range RPN 0 gives.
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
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
/// The node reports idle while every output is zero.
///
/// ```
/// use tutti_graph_node::{Node, RenderConfig};
/// use tutti_midi_nodes_cv::{ControllersToCv, Signal};
/// use tutti_ump::midi1::control_change::ControllerNumber;
///
/// let brightness = ControllerNumber::new(74).unwrap();
/// let mut node = ControllersToCv::new([Signal::Controller(brightness), Signal::PitchBend])?;
/// let (declaration, _processor) = Node::<f32>::prepare(&mut node, &RenderConfig::default())?;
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
        Signal::Controller(ControllerNumber::PAN) => Some(state.pan().get()),
        Signal::PitchBend => Some(state.pitch().get() / 12.0),
        Signal::ChannelPressure => Some(state.pressure().get()),
        _ => None,
    }
}

fn fraction(value: ControlValue) -> f64 {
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

/// The value `signal` takes from a channel voice message, `None` if the message does not move it.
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
        Signal::PitchBend => {
            let moves = match message {
                ChannelVoice::PitchBend(_)
                | ChannelVoice::RegisteredController { .. }
                | ChannelVoice::RelativeRegisteredController { .. } => true,
                // A MIDI 1.0 Data Increment or Decrement steps the bend range.
                ChannelVoice::ControlChange { controller, .. } => {
                    reset || DataStep::from_controller(controller).is_some()
                }
                _ => false,
            };
            kept(signal, state).filter(|_| moves)
        }
        Signal::ChannelPressure => kept(signal, state)
            .filter(|_| reset || matches!(message, ChannelVoice::ChannelPressure(_))),
        Signal::NotePressure | Signal::NoteController(_) | Signal::NoteAssignable(_) => None,
    }
}

/// One output and where it stands.
#[derive(Clone, Copy, Debug)]
struct Output {
    signal: Signal,
    port: AudioOutput,
    value: f64,
    /// Whether it is zero in every frame of the block so far.
    zero: bool,
}

impl Output {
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
        _config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Ports::new();
        let events = ports.event_input();
        // The per-note signals follow one note, the latest, which mono and legato agree on.
        let voice = Voice::new(Mode::Mono, self.filter);
        let start = voice.channel(self.filter.channel.unwrap_or(MidiChannel::MIN));
        let outputs = self
            .signals
            .iter()
            .map(|&signal| Output {
                signal,
                port: ports.audio_output(ChannelMap::MONO),
                value: kept(signal, start).unwrap_or(0.0),
                zero: true,
            })
            .collect();
        let processor = ControllersToCvProcessor {
            events,
            voice,
            outputs,
            idle: Idle::new(Tail::None),
        };
        Ok(ports.finish(processor))
    }
}

struct ControllersToCvProcessor {
    events: EventInput,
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
        let mut at = 0;
        while at < frames.get() {
            let (voice, outputs) = (&mut self.voice, &mut self.outputs);
            let end = events_at(io, self.events, at, |ump| {
                let heard = voice.hear(ump, |expression| {
                    for output in outputs.iter_mut() {
                        output.express(expression);
                    }
                });
                if let Some(Heard {
                    channel, message, ..
                }) = heard
                {
                    let state = voice.channel(channel);
                    for output in outputs.iter_mut() {
                        if let Some(value) = moved(output.signal, message, state) {
                            output.value = value;
                        }
                    }
                }
            });
            for output in &mut self.outputs {
                io.audio_output(output.port).plane_mut(0)[at..end]
                    .fill(F::from_design(output.value));
                output.zero &= output.value == 0.0;
            }
            at = end;
        }

        let mut quiet = true;
        for output in &self.outputs {
            if output.zero {
                io.silence_audio_output(output.port);
            }
            quiet &= output.zero;
        }
        if self.idle.rest(quiet, frames, || {}) {
            io.report_idle();
        }
    }
}
