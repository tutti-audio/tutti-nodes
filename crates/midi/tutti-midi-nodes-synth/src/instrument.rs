//! The instrument node.

use core::fmt;
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::{Offset, Ramp};
use tutti_dsp_spatial::{PanLaw, pan_gains};
use tutti_general_midi::{channel_volume, master, pan};
use tutti_graph_node::{
    AudioOutput, Declaration, EventInput, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, Ports};
use tutti_param::Param;
use tutti_ump::midi1::MidiChannel;
use tutti_ump::{Group, Ump};
use tutti_units::{Amplitude, Samples, Seconds, Semitones};
use tutti_voice_allocation::{FrameClock, Input, InputReader, Patch, VoiceConfig, VoiceTable};

use crate::fade::{Fade, Played};
use crate::voice::InstrumentVoice;

/// How long a channel's gain takes to reach the level a Volume, Expression, Pan or Master
/// Volume message gives, for a channel that has a voice sounding.
pub const GAIN_RAMP: Seconds = Seconds::new(0.005);

/// The frames over which the note a stolen voice played fades out: 5.3 ms at 48 kHz.
pub const STEAL_FADE: Samples = Samples::new(256);

/// The largest level [`InstrumentControls::level`] plays, a linear gain of one million (120 dB):
/// a larger one reads as this, so the output of an `f32` graph stays finite.
pub const MAX_LEVEL: f64 = 1.0e6;

const CHANNELS: usize = 16;

/// The cells an app writes to move an [`Instrument`]; clones share the cells.
#[derive(Clone, Debug)]
pub struct InstrumentControls {
    /// The gain over the whole output, a linear gain. A control input moves it in decibels, at
    /// every frame.
    pub level: Param<Amplitude>,
}

/// A polyphonic instrument: notes in, stereo out.
///
/// The notes are `tutti-voice-allocation`'s [`VoiceTable`], so polyphony, stealing, the pedals,
/// mono and legato, bend, tuning, per-note values and MPE zones are the allocator's and its
/// receivers' rules, and `P` says which voices a note starts. `V` is the voice that sounds one
/// ([`InstrumentVoice`]).
///
/// # Ports
///
/// The declaration is, in this order:
///
/// 1. event input: the MIDI packets;
/// 2. audio input 0: the level control input, mono, an offset in decibels;
/// 3. audio output 0: stereo.
///
/// # Events
///
/// Each event acts from its own frame: a note starts at exactly that frame. The node reads the
/// packets of one Group (the first, unless it is told another): the channel voice messages of
/// every channel, or of one, in MIDI 2.0 or, translated by the allocator's receiver, MIDI 1.0.
/// Whatever the channel, it reads the Group's Universal System Exclusive messages (to its device
/// ID or to all devices), Active Sensing (more than 330 ms with no message of the Group then
/// turns every voice off, at the first frame past that time) and System Reset. A reply (a Bulk
/// Tuning Dump) is dropped: the node has no event output.
///
/// # Stealing
///
/// A new note that takes a sounding voice starts at its event's frame, and the note it takes
/// fades out beside it in a straight line to silence over [`STEAL_FADE`] frames, at the gains its
/// channel had then, so the output does not step. General MIDI 2 asks for 32 voices and says
/// nothing of which gives way or how (section 2.2); a note heard at its own frame is what every
/// other path of this node does, so the old note is faded rather than the new one delayed. The
/// fading note follows no later message but System Reset, which silences it too. A voice taken
/// before it gave a frame has nothing to fade.
///
/// # Level
///
/// Each voice is mono and placed by its channel: Volume (CC 7), Expression (CC 11) and Master
/// Volume by General MIDI 2's square law (sections 3.3.4, 3.3.6 and 4.1), and Pan (CC 10) at
/// constant power by RP-036, so a centred voice is `cos(pi/4)` on each side. A change to a
/// channel that is sounding reaches its new gain in [`GAIN_RAMP`]; on a silent channel it is
/// there at once. The level cell is over all of them. Master Balance moves nothing: no
/// specification gives its curve.
///
/// # Idle
///
/// The node reports idle in a block no voice or fading note sounded in and that it ends with
/// neither, so from
/// then on it gives zeros until an event arrives, and the renderer calls it again for that event. A
/// write to the level cell wakes nothing: with no voice there is nothing it moves.
///
/// ```
/// use core::num::NonZeroUsize;
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::RenderConfig;
/// use tutti_midi_nodes_synth::{Instrument, MelodicPatch, SynthVoice};
/// use tutti_voice_allocation::VoiceConfig;
///
/// let (voice, _voice_controls) = SynthVoice::new();
/// let rules = VoiceConfig::poly(NonZeroUsize::new(32).unwrap());
/// let (mut instrument, _controls) = Instrument::new(rules, MelodicPatch, voice);
/// let (declaration, _processor) =
///     prepare_alone::<f32>(&mut instrument, &RenderConfig::default())?;
/// assert_eq!(declaration.event_inputs().len(), 1);
/// assert_eq!(declaration.audio_outputs().len(), 1);
/// # Ok::<(), tutti_graph_node::PrepareError>(())
/// ```
pub struct Instrument<V, P> {
    rules: VoiceConfig,
    patch: P,
    voice: V,
    level: Param<Amplitude>,
    group: Group,
    channel: Option<MidiChannel>,
}

impl<V, P> fmt::Debug for Instrument<V, P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Instrument")
            .field("rules", &self.rules)
            .field("group", &self.group)
            .field("channel", &self.channel)
            .finish_non_exhaustive()
    }
}

impl<V: InstrumentVoice, P: Patch + Clone + Send + 'static> Instrument<V, P> {
    /// An instrument of `rules.polyphony` voices like `voice`, which start as `patch` says, at a
    /// level of 1, and the cells that move it. `rules.device` is the Device ID of its Universal
    /// System Exclusive messages.
    #[must_use]
    pub fn new(rules: VoiceConfig, patch: P, voice: V) -> (Self, InstrumentControls) {
        let controls = InstrumentControls {
            level: Param::new(Amplitude::UNITY),
        };
        let node = Self {
            rules,
            patch,
            voice,
            level: controls.level.clone(),
            group: Group::MIN,
            channel: None,
        };
        (node, controls)
    }

    /// The instrument reading the messages of `group` (the first Group without this).
    #[must_use]
    pub const fn with_group(mut self, group: Group) -> Self {
        self.group = group;
        self
    }

    /// The instrument reading the channel voice messages of `channel` alone. Without this it
    /// plays every channel of its Group.
    #[must_use]
    pub const fn with_channel(mut self, channel: MidiChannel) -> Self {
        self.channel = Some(channel);
        self
    }
}

impl<F: Float, V: InstrumentVoice, P: Patch + Clone + Send + 'static> Node<F> for Instrument<V, P> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let config = cx.config();
        let rate = config.sample_rate();
        let mut ports = Ports::new();
        let events = ports.event_input();
        let level = Control::declare(
            &mut ports,
            self.level.clone(),
            Offset::Decibels,
            Amplitude::MIN..=Amplitude::clamped(MAX_LEVEL),
        );
        let out = ports.audio_output(ChannelMap::STEREO);
        let block = config.max_block().get();
        let mut voice = self.voice.clone();
        voice.prepare(rate);
        let table = VoiceTable::new(self.rules, || Played::new(voice.clone()));
        // `as` saturates, and a rate is positive.
        let steps = Samples::new((GAIN_RAMP.get() * rate.get()).round() as usize);
        let processor = InstrumentProcessor {
            events,
            level,
            out,
            input: InputReader::new(self.group, self.rules.device),
            clock: FrameClock::new(rate),
            channel: self.channel,
            table,
            patch: self.patch.clone(),
            gains: [[Ramp::new(0.0).with_steps(steps); 2]; CHANNELS],
            mono: vec![F::ZERO; block.max(STEAL_FADE.get())],
            fade: Fade::new(STEAL_FADE),
            mix: [vec![F::ZERO; block], vec![F::ZERO; block]],
            float: PhantomData,
        };
        Ok(ports.finish(processor))
    }
}

struct InstrumentProcessor<F, V: InstrumentVoice, P> {
    events: EventInput,
    level: Control<Amplitude>,
    out: AudioOutput,
    input: InputReader,
    clock: FrameClock,
    channel: Option<MidiChannel>,
    table: VoiceTable<Played<V>>,
    patch: P,
    /// Each channel's left and right gain.
    gains: [[Ramp<f64>; 2]; CHANNELS],
    /// One voice's block, or the frames of one note fading out.
    mono: Vec<F>,
    /// The notes stolen voices played, still fading out.
    fade: Fade<F, 2>,
    /// The voices summed, left and right, before the level.
    mix: [Vec<F>; 2],
    float: PhantomData<fn() -> F>,
}

impl<F: Float, V: InstrumentVoice, P: Patch> InstrumentProcessor<F, V, P> {
    /// The channels with a voice in the table, one bit for each.
    fn sounding(&self) -> u16 {
        self.table
            .iter()
            .fold(0, |bits, played| bits | 1 << played.voice.channel().get())
    }

    /// Aims each channel's gains at what it has been told. A channel of `ramping` moves there in
    /// [`GAIN_RAMP`]; the others are there at once.
    fn aim(&mut self, ramping: u16) {
        let allocator = self.table.allocator();
        let master = master::gain(allocator.master()).get();
        for channel in MidiChannel::all() {
            let state = allocator.channel(channel);
            let level = channel_volume::gain(state.volume(), state.expression()).get() * master;
            let position = pan::stereo_position_from_steps(state.pan_steps());
            let (left, right) = pan_gains::<f64>(position, PanLaw::Sine);
            let at_once = ramping & (1 << channel.get()) == 0;
            for (ramp, gain) in self.gains[channel.index()].iter_mut().zip([left, right]) {
                ramp.retarget(level * gain);
                if at_once {
                    ramp.jump_to_target();
                }
            }
        }
    }

    /// Reads one packet at output frame `frame`.
    fn read(&mut self, ump: Ump, frame: u64) {
        let Some(input) = self.input.read(ump) else {
            return;
        };
        let now = self.clock.instant(frame);
        if input == Input::ActiveSensing {
            self.table.receive_active_sensing(now, &());
            return;
        }
        self.table.receive_other(now, &());
        let reads = |channel| self.channel.is_none_or(|own| own == channel);
        let (channel, message) = match input {
            Input::Universal(&addressed) => {
                // The node has no event output to send a reply on.
                let _ = self.table.apply_universal(addressed, &());
                return;
            }
            Input::SystemReset => {
                self.table.reset();
                self.fade.clear();
                return;
            }
            Input::Midi1(channel, message) if reads(channel) => {
                // `None` is part of a sequence that is not complete.
                match self.table.translate(channel, message) {
                    Some(message) => (channel, message),
                    None => return,
                }
            }
            Input::Midi2(channel, message) if reads(channel) => (channel, message),
            _ => return,
        };
        // What each channel's voices are sounding at, which the message may move.
        let allocator = self.table.allocator();
        let bends: [Semitones; CHANNELS] = core::array::from_fn(|index| {
            MidiChannel::new(index as u8)
                .map_or(Semitones::new(0.0), |of| allocator.channel_pitch(of))
        });
        let Self {
            table,
            patch,
            gains,
            mono,
            fade,
            ..
        } = self;
        table.receive_stealing(channel, message, patch, &(), |played| {
            if !played.heard {
                return;
            }
            let channel = played.voice.channel();
            let mono = &mut mono[..STEAL_FADE.get()];
            played.voice.render(bends[channel.index()], mono);
            // A copy reads the gains from this frame on; the channel's own move as before.
            let [mut left, mut right] = gains[channel.index()];
            let (left, right) = (left.block(STEAL_FADE), right.block(STEAL_FADE));
            fade.add(mono, |frame| [left.value_at(frame), right.value_at(frame)]);
        });
    }

    /// Renders the frames `range` of the block that starts at output frame `first` into the mix,
    /// with no event inside them, turning the voices off at the frame the input has been silent
    /// too long. A silence ends at most once between two events.
    fn render(&mut self, first: u64, range: Range<usize>) {
        let mut start = range.start;
        if let Some(deadline) = self.table.allocator().deadline() {
            let timeout = self.clock.frame(deadline);
            if timeout < first + range.end as u64 {
                // Before the range's end, so it fits in `usize`.
                let at = (timeout.saturating_sub(first) as usize).max(start);
                self.render_span(start..at);
                let ramping = self.sounding();
                self.table
                    .on_timeout(self.clock.instant(first + at as u64), &());
                self.aim(ramping);
                start = at;
            }
        }
        self.render_span(start..range.end);
    }

    /// Sums the voices over `span`, each at its channel's gains, and frees those that ended.
    fn render_span(&mut self, span: Range<usize>) {
        let frames = span.len();
        let Self {
            table,
            gains,
            mono,
            mix: [left, right],
            fade,
            ..
        } = self;
        let (left, right) = (&mut left[span.clone()], &mut right[span]);
        left.fill(F::ZERO);
        right.fill(F::ZERO);
        let mono = &mut mono[..frames];
        table.retain(|played, allocator| {
            played.heard |= frames > 0;
            let voice = &mut played.voice;
            let channel = voice.channel();
            voice.render(allocator.channel_pitch(channel), mono);
            // A copy reads the gains of the span; the channel's own move on once, below.
            let [mut to_left, mut to_right] = gains[channel.index()];
            let (to_left, to_right) = (
                to_left.block(Samples::new(frames)),
                to_right.block(Samples::new(frames)),
            );
            for (frame, &sample) in mono.iter().enumerate() {
                left[frame] += sample * F::from_design(to_left.value_at(frame));
                right[frame] += sample * F::from_design(to_right.value_at(frame));
            }
            !voice.is_at_rest()
        });
        fade.mix_into([left, right]);
        for ramp in gains.iter_mut().flatten() {
            ramp.advance(Samples::new(frames));
        }
    }
}

impl<F: Float, V: InstrumentVoice, P: Patch + Send> Processor<F> for InstrumentProcessor<F, V, P> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let first = io.output_frame().get();
        let frames = io.block_frames().get();
        for (range, events) in io.event_input(self.events).segments() {
            if !events.is_empty() {
                let frame = first + range.start as u64;
                let ramping = self.sounding();
                for event in events {
                    self.read(*event.value, frame);
                }
                self.aim(ramping);
            }
            self.render(first, range);
        }
        let silent;
        {
            let (inputs, mut outputs) = io.audio();
            let steady = self.level.is_silent(&inputs);
            let gain = self.level.value();
            let mut out = outputs.get_mut(self.out);
            for (side, mix) in self.mix.iter().enumerate() {
                let plane = out.plane_mut(side);
                for (frame, (sample, &mixed)) in plane.iter_mut().zip(&mix[..frames]).enumerate() {
                    let gain = if steady {
                        gain
                    } else {
                        self.level.value_at(&inputs, frame)
                    };
                    *sample = mixed * F::from_design(gain);
                }
            }
            silent = self
                .mix
                .iter()
                .all(|mix| mix[..frames].iter().all(|&y| y == F::ZERO));
        }
        if silent {
            io.silence_audio_output(self.out);
            if self.table.is_empty() && self.fade.is_empty() {
                io.report_idle();
            }
        }
    }
}
