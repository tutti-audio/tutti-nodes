//! The instrument node.

use core::fmt;
use core::marker::PhantomData;
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_spatial::{PanLaw, pan_gains};
use tutti_general_midi::{channel_volume, effect_send, key_based_instrument_control, master, pan};
use tutti_graph_node::{
    AudioOutput, Declaration, EventInput, Io, Node, PrepareContext, PrepareError, Processor,
};
use tutti_nodes_control::{Control, Ports};
use tutti_param::Param;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_ump::midi1::{MidiChannel, U7};
use tutti_ump::{Group, Ump};
use tutti_units::{Amplitude, Pan, Samples, Seconds};
use tutti_voice_allocation::{
    FrameClock, Input, InputReader, Patch, VoiceAllocator, VoiceConfig, VoiceTable,
};

use crate::effects::{self, EFFECT_OUTPUTS};
use crate::fade::{Fade, Played};
use crate::modulation::Modulation;
use crate::voice::InstrumentVoice;

/// How long the gains of a sounding note take to reach what a Volume, Expression, Pan, send,
/// Master Volume or Key-Based Instrument Control message gives.
pub const GAIN_RAMP: Seconds = Seconds::new(0.005);

/// The frames over which a note silenced at once fades out, one a stolen voice played or one
/// that is cut: 5.3 ms at 48 kHz, 5.8 ms at 44.1 kHz.
pub const CUT_FADE: Samples = Samples::new(256);

/// The largest level [`InstrumentControls::level`] plays, a linear gain of one million (120 dB):
/// a larger one reads as this, so the output of an `f32` graph stays finite.
pub const MAX_LEVEL: f64 = 1.0e6;

const CHANNELS: usize = 16;

/// The planes of the outputs: left and right of the main output, the reverb send and the chorus
/// send.
const PLANES: usize = 6;

/// The stereo pairs among them.
const OUTPUTS: usize = PLANES / 2;

/// The cells an app writes to move an [`Instrument`]; clones share the cells.
#[derive(Clone, Debug)]
pub struct InstrumentControls {
    /// The gain over the whole output, a linear gain. A control input moves it in decibels, at
    /// every frame.
    pub level: Param<Amplitude>,
}

/// A polyphonic instrument: notes in, stereo out, with the stereo sends of a reverb and a chorus
/// and the control signals that set them.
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
/// 3. audio output 0: stereo, the notes;
/// 4. audio output 1: stereo, the reverb send;
/// 5. audio output 2: stereo, the chorus send;
/// 6. audio output 3: mono, the Reverb Time, an offset in seconds;
/// 7. audio output 4: mono, the chorus's Mod Rate, an offset in octaves;
/// 8. audio output 5: mono, the chorus's Mod Depth, an offset in seconds;
/// 9. audio output 6: mono, the chorus's Feedback, an offset added to the feedback;
/// 10. audio output 7: mono, the chorus's send to the reverb, a linear gain.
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
/// # Stealing and cuts
///
/// A note silenced at once falls in a straight line to silence over [`CUT_FADE`] frames from its
/// message's frame, at the gains its channel had then, so the output does not step:
///
/// - the note a new one takes the voice of; the new note starts at its event's frame beside it.
///   General MIDI 2 asks for 32 voices and says nothing of which gives way or how (section 2.2);
///   a note heard at its own frame is what every other path of this node does, so the old note
///   is faded rather than the new one delayed;
/// - every note of a channel on All Sound Off, whatever its envelope's release is and whatever
///   pedal keeps it: MIDI 1.0 has the envelopes at zero as soon as possible, and General MIDI 2
///   has the sound muted as quickly as possible without a click (section 3.5.1);
/// - a note of a Rhythm Channel that another of its exclusive group mutes, promptly (section
///   2.8.1);
/// - every note on GM2 System On or GM1 System On, which mute without a click (section 4.9).
///
/// The fading note follows no later message but System Reset, which silences it at once. A voice
/// silenced before it gave a frame has nothing to fade.
///
/// # Level
///
/// Each voice is mono and placed by its channel: Volume (CC 7), Expression (CC 11) and Master
/// Volume by General MIDI 2's square law (sections 3.3.4, 3.3.6 and 4.1), and Pan (CC 10) at
/// constant power by RP-036, so a centred voice is `cos(pi/4)` on each side. A change reaches a
/// sounding note's gains in [`GAIN_RAMP`]; a new note is at them at once. The level cell is over
/// all three outputs. Master Balance moves nothing: no specification gives its curve.
///
/// # Sends
///
/// General MIDI 2 has one reverb and one chorus for the whole device, and each channel sends to
/// them: Reverb Send Level (CC 91, section 3.3.19, 40 at first) and Chorus Send Level (CC 93,
/// section 3.3.20, 0 at first), each linear in amplitude. A send output is every note as the main
/// output has it, times its channel's level. The effects are the graph's nodes, wired after the
/// send outputs.
///
/// # Effect settings
///
/// Global Parameter Control (sections 4.4 and 4.5) sets the Reverb's Type and Time and the
/// Chorus's Type, Mod Rate, Mod Depth, Feedback and Send to Reverb. The node gives them on
/// outputs 3 to 7, which are wired to the control inputs of the effect nodes: each is what the
/// messages have changed from the initial status, by the law of the control input it is for, so
/// the effect's cell is set to [`EffectSettings::initial`](crate::EffectSettings::initial):
///
/// - output 3 to the `low` decay input of an `Fdn` (or the decay input of a `Plate`), whose
///   longest decay is at least 9 s;
/// - outputs 4, 5 and 6 to the rate, depth and feedback inputs of a `SweptDelay`, whose centre is
///   at least 20 ms where every Mod Depth is to be whole (the depth of value 127 is 20 ms either
///   side);
/// - output 7 to the gain input of a `Vca` on the chorus's output, which goes to the reverb's
///   input beside the reverb send: the graph sums them.
///
/// A Type is heard as the parameters selecting it sets (the specification's names are examples
/// of designs, not algorithms: section 4.4.1). A value changes at its message's frame, and
/// GM2 System On, GM1 System On and System Reset return every output to 0.
///
/// # Keys of a Rhythm Channel
///
/// Key-Based Instrument Control (CA-023; General MIDI 2 section 4.8) sets four values of one key
/// of a Rhythm Channel, and they act on a sounding note too:
///
/// - Volume scales the note by `value / 64`, so 64 is the key as it was.
/// - Pan places the key; without a message it is the Drum Set's preset (Appendix B). The
///   channel's Pan moves it from there: the two positions, each from -1 to 1, are added and kept
///   in that range.
/// - Reverb Send and Chorus Send stand for the key's preset send, which here is the whole of the
///   channel's level: the send is the channel's level times `value / 127`.
///
/// That the channel's Pan and send levels act over the whole kit, with the key's values inside
/// them, is this node's reading: the specification gives the key's values in place of its
/// presets and names no law for the two together.
///
/// # Idle
///
/// The node reports idle in a block no voice or fading note sounded in and that it ends with
/// neither, and names the value each effect setting rests at ([`Io::rest_audio`]). From then on
/// its sends and its notes read as zeros and its settings as they are, until an event arrives, and
/// the renderer calls it again for that event. A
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
/// assert_eq!(declaration.audio_outputs().len(), 8);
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
        let outs = core::array::from_fn(|_| ports.audio_output(ChannelMap::STEREO));
        let settings = core::array::from_fn(|_| ports.audio_output(ChannelMap::MONO));
        let block = config.max_block().get();
        let mut voice = self.voice.clone();
        voice.prepare(rate);
        // `as` saturates, and a rate is positive.
        let steps = Samples::new((GAIN_RAMP.get() * rate.get()).round() as usize);
        let table = VoiceTable::new(self.rules, || Played::new(voice.clone(), steps));
        let processor = InstrumentProcessor {
            events,
            level,
            outs,
            input: InputReader::new(self.group, self.rules.device),
            clock: FrameClock::new(rate),
            channel: self.channel,
            table,
            patch: self.patch.clone(),
            mono: vec![F::ZERO; block.max(CUT_FADE.get())],
            fade: Fade::new(CUT_FADE),
            mix: core::array::from_fn(|_| vec![F::ZERO; block]),
            settings,
            setting: [F::ZERO; EFFECT_OUTPUTS],
            controls: core::array::from_fn(|_| vec![F::ZERO; block]),
            float: PhantomData,
        };
        Ok(ports.finish(processor))
    }
}

struct InstrumentProcessor<F, V: InstrumentVoice, P> {
    events: EventInput,
    level: Control<Amplitude>,
    outs: [AudioOutput; OUTPUTS],
    input: InputReader,
    clock: FrameClock,
    channel: Option<MidiChannel>,
    table: VoiceTable<Played<V>>,
    patch: P,
    /// One voice's block, or the frames of one note fading out.
    mono: Vec<F>,
    /// The notes silenced at once, still fading out.
    fade: Fade<F, PLANES>,
    /// The voices summed on each plane of the outputs, before the level.
    mix: [Vec<F>; PLANES],
    /// The control outputs of the effect settings.
    settings: [AudioOutput; EFFECT_OUTPUTS],
    /// What each gives from the frame reached.
    setting: [F; EFFECT_OUTPUTS],
    /// The block of each.
    controls: [Vec<F>; EFFECT_OUTPUTS],
    float: PhantomData<fn() -> F>,
}

impl<F: Float, V: InstrumentVoice, P: Patch> InstrumentProcessor<F, V, P> {
    /// Aims each voice's gains at what its channel and key have been told, and the control
    /// outputs at what the effects have.
    fn aim(&mut self) {
        let allocator = self.table.allocator();
        self.setting = effects::outputs(allocator.reverb(), allocator.chorus()).map(F::from_design);
        self.table.retain(|played, allocator| {
            played.aim(gains(allocator, played.channel, played.key));
            true
        });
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
        // What each channel's voices are sounding at, which the message may move.
        let allocator = self.table.allocator();
        let sounding: [Modulation; CHANNELS] = core::array::from_fn(|index| {
            MidiChannel::new(index as u8).map_or_else(Modulation::default, |channel| {
                Modulation::from_channel(allocator, channel)
            })
        });
        let reads = |channel| self.channel.is_none_or(|own| own == channel);
        let (channel, message) = match input {
            Input::Universal(&addressed) => {
                let Self {
                    table, mono, fade, ..
                } = self;
                // The node has no event output to send a reply on.
                let _ = table.apply_universal_silencing(addressed, &(), |played| {
                    fade_out(fade, mono, &sounding, played);
                });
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
        let Self {
            table,
            patch,
            mono,
            fade,
            ..
        } = self;
        table.receive_silencing(channel, message, patch, &(), |played| {
            fade_out(fade, mono, &sounding, played);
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
                self.table
                    .on_timeout(self.clock.instant(first + at as u64), &());
                self.aim();
                start = at;
            }
        }
        self.render_span(start..range.end);
    }

    /// Sums the voices over `span`, each at its gains, and frees those that ended.
    fn render_span(&mut self, span: Range<usize>) {
        let frames = span.len();
        let Self {
            table,
            mono,
            mix,
            fade,
            setting,
            controls,
            ..
        } = self;
        for (control, &value) in controls.iter_mut().zip(setting.iter()) {
            control[span.clone()].fill(value);
        }
        let mut mix = mix.each_mut().map(|plane| &mut plane[span.clone()]);
        for plane in &mut mix {
            plane.fill(F::ZERO);
        }
        let mono = &mut mono[..frames];
        table.retain(|played, allocator| {
            played.heard |= frames > 0;
            played
                .voice
                .render(&Modulation::from_channel(allocator, played.channel), mono);
            let [left, right, reverb, chorus] = played
                .gains
                .each_mut()
                .map(|ramp| ramp.block(Samples::new(frames)));
            let [
                to_left,
                to_right,
                reverb_left,
                reverb_right,
                chorus_left,
                chorus_right,
            ] = &mut mix;
            for (frame, &sample) in mono.iter().enumerate() {
                let (left, right) = (left.value_at(frame), right.value_at(frame));
                let (reverb, chorus) = (reverb.value_at(frame), chorus.value_at(frame));
                to_left[frame] += sample * F::from_design(left);
                to_right[frame] += sample * F::from_design(right);
                reverb_left[frame] += sample * F::from_design(left * reverb);
                reverb_right[frame] += sample * F::from_design(right * reverb);
                chorus_left[frame] += sample * F::from_design(left * chorus);
                chorus_right[frame] += sample * F::from_design(right * chorus);
            }
            !played.voice.is_at_rest()
        });
        fade.mix_into(mix);
    }
}

/// Adds the note `played` sounds to the fades, as its channel had it and at the gains it has,
/// before its voice is taken from it. A note that gave no frame has nothing to fade.
fn fade_out<F: Float, V: InstrumentVoice>(
    fade: &mut Fade<F, PLANES>,
    mono: &mut [F],
    sounding: &[Modulation; CHANNELS],
    played: &mut Played<V>,
) {
    if !played.heard {
        return;
    }
    let mono = &mut mono[..CUT_FADE.get()];
    played.voice.render(&sounding[played.channel.index()], mono);
    // Copies read the gains from this frame on; the note's own are aimed anew.
    let mut ramps = played.gains;
    let [left, right, reverb, chorus] = ramps.each_mut().map(|ramp| ramp.block(CUT_FADE));
    fade.add(mono, |frame| {
        let (left, right) = (left.value_at(frame), right.value_at(frame));
        let (reverb, chorus) = (reverb.value_at(frame), chorus.value_at(frame));
        [
            left,
            right,
            left * reverb,
            right * reverb,
            left * chorus,
            right * chorus,
        ]
    });
}

/// The gains of a note of `key` on `channel`: left and right of the main output, and the reverb
/// and chorus sends from it.
fn gains(allocator: &VoiceAllocator, channel: MidiChannel, key: NoteNumber) -> [f64; 4] {
    let state = allocator.channel(channel);
    // The presets on a Melody Channel.
    let controls = allocator.key_controls(channel, key);
    let level = channel_volume::gain(state.volume(), state.expression()).get()
        * master::gain(allocator.master()).get()
        * key_based_instrument_control::volume_ratio(controls.volume).get();
    let mut position = pan::stereo_position_from_steps(state.pan_steps()).get();
    // `None` on a Melody Channel, and for a key its Drum Set gives no sound.
    if let Some(key_pan) = allocator.key_pan(channel, key) {
        // A 7-bit value is the 14-bit one with a zero LSB.
        let own = pan::stereo_position_from_steps(f64::from(key_pan.get()) * 128.0);
        position += own.get();
    }
    let (left, right) = pan_gains::<f64>(Pan::clamped(position), PanLaw::Sine);
    let key_send = |value: Option<U7>| value.map_or(1.0, |value| f64::from(value.get()) / 127.0);
    [
        level * left,
        level * right,
        effect_send::level(state.reverb_send()).get() * key_send(controls.reverb_send),
        effect_send::level(state.chorus_send()).get() * key_send(controls.chorus_send),
    ]
}

impl<F: Float, V: InstrumentVoice, P: Patch + Send> Processor<F> for InstrumentProcessor<F, V, P> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let first = io.output_frame().get();
        let frames = io.block_frames().get();
        for (range, events) in io.event_input(self.events).segments() {
            if !events.is_empty() {
                let frame = first + range.start as u64;
                for event in events {
                    self.read(*event.value, frame);
                }
                self.aim();
            }
            self.render(first, range);
        }
        let mut silent = [false; OUTPUTS];
        let mut unset = [false; EFFECT_OUTPUTS];
        {
            let (inputs, mut outputs) = io.audio();
            let steady = self.level.is_silent(&inputs);
            let gain = self.level.value();
            for ((&output, sides), silent) in self
                .outs
                .iter()
                .zip(self.mix.as_chunks::<2>().0)
                .zip(&mut silent)
            {
                let mut out = outputs.get_mut(output);
                for (side, mix) in sides.iter().enumerate() {
                    let plane = out.plane_mut(side);
                    for (frame, (sample, &mixed)) in
                        plane.iter_mut().zip(&mix[..frames]).enumerate()
                    {
                        let gain = if steady {
                            gain
                        } else {
                            self.level.value_at(&inputs, frame)
                        };
                        *sample = mixed * F::from_design(gain);
                    }
                }
                *silent = sides
                    .iter()
                    .all(|mix| mix[..frames].iter().all(|&y| y == F::ZERO));
            }
            for ((&output, control), unset) in
                self.settings.iter().zip(&self.controls).zip(&mut unset)
            {
                let control = &control[..frames];
                outputs
                    .get_mut(output)
                    .plane_mut(0)
                    .copy_from_slice(control);
                *unset = control.iter().all(|&y| y == F::ZERO);
            }
        }
        for (&output, &silent) in self.outs.iter().zip(&silent) {
            if silent {
                io.silence_audio_output(output);
            }
        }
        for (&output, &unset) in self.settings.iter().zip(&unset) {
            if unset {
                io.silence_audio_output(output);
            }
        }
        if silent == [true; OUTPUTS] && self.table.is_empty() && self.fade.is_empty() {
            // A setting moves only at an event, so it stands at what the last one left.
            for (&output, &value) in self.settings.iter().zip(&self.setting) {
                if value != F::ZERO {
                    io.rest_audio(output, 0, value);
                }
            }
            io.report_idle();
        }
    }
}
