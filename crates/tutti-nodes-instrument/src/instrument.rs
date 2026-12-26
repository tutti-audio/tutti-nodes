//! The instrument node.

use arrayvec::ArrayVec;
use core::fmt;
use core::marker::PhantomData;
use core::num::NonZeroUsize;
use core::ops::Range;
use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_general_midi::master;
use tutti_graph_node::{
    AudioOutput, Declaration, EventInput, EventOutput, FixedRate, Io, Node, PrepareContext,
    PrepareError, Processor, RelativeRate,
};
use tutti_nodes_control::{Control, Ports};
use tutti_nodes_cut::CutFade;
use tutti_param::{Controls, Param};
use tutti_rt_metrics::SharedCounter;
use tutti_ump::midi1::{MidiChannel, U7};
use tutti_ump::{Form, Group, Ump, sysex7};
use tutti_units::{Amplitude, Frame, Losses, Samples, Seconds};
use tutti_universal_sysex::tuning::KeyTable;
use tutti_voice_allocation::{
    Addressed, ControllerState, FrameClock, Input, InputReader, NoteVoice, Patch, VoiceConfig,
    VoiceTable,
};

use crate::channel::VoiceChannel;
use crate::effects::{self, EFFECT_OUTPUTS};
use crate::modulation::Modulation;
use crate::patch::{InstrumentPatch, PatchReader, VoiceFeed};
use crate::played::Played;
use crate::voice::{InstrumentVoice, VoiceOutputs};

/// How long the gains of a sounding note take to reach what a Master Volume or Balance message
/// gives, and,
/// through a [`ChannelStrip`](crate::ChannelStrip), a Volume, Expression, Pan, send or
/// Key-Based Instrument Control message.
pub const GAIN_RAMP: Seconds = Seconds::new(0.005);

/// The frames over which a note silenced at once fades out, one a stolen voice played or one
/// that is cut: 5.3 ms at 48 kHz, 5.8 ms at 44.1 kHz.
pub const CUT_FADE: Samples = Samples::new(256);

/// The largest level [`InstrumentControls::level`] plays, a linear gain of one million (120 dB):
/// a larger one reads as this, so the output of an `f32` graph stays finite.
pub const MAX_LEVEL: f64 = 1.0e6;

/// The most replies to Universal System Exclusive messages an [`Instrument`] sends in any span
/// of the graph's largest block.
pub const REPLIES_PER_BLOCK: usize = 4;

/// The SysEx7 packets of the longest reply, a Bulk Tuning Dump with a bank: 407 bytes, six a
/// packet.
const REPLY_PACKETS: u32 = 68;

const CHANNELS: usize = 16;

/// The planes of the outputs: left and right of the main output, the reverb send and the chorus
/// send.
const PLANES: usize = 6;

/// The stereo pairs among them.
const OUTPUTS: usize = PLANES / 2;

/// The cells an app writes to move an [`Instrument`]; clones share the cells.
#[derive(Clone, Debug, Controls)]
pub struct InstrumentControls {
    /// The gain over the whole output, a linear gain. A control input moves it in decibels, at
    /// every frame.
    pub level: Param<Amplitude>,
    /// The counts.
    #[controls(skip)]
    pub readings: InstrumentReadings,
}

/// The counts of an [`Instrument`]. Each counts from when the node was made, and a clone reads the
/// same count.
#[derive(Clone, Debug)]
pub struct InstrumentReadings {
    /// The replies not sent, as past [`REPLIES_PER_BLOCK`] (`refused`).
    pub unsent_replies: SharedCounter<Losses>,
    /// The frames voices gave without what they read
    /// ([`InstrumentVoice::missing`]), summed over the voices (`lost`): late pages of a
    /// streamed bank, for one.
    pub missing: SharedCounter<Losses>,
}

/// A polyphonic instrument: notes in, stereo out, with the stereo sends of a reverb and a chorus
/// and the control signals that set them.
///
/// The notes are `tutti-voice-allocation`'s [`VoiceTable`], so polyphony, stealing, the pedals,
/// mono and legato, bend, tuning, per-note values and MPE zones are the allocator's and its
/// receivers' rules, and `P` says which voices a note starts ([`InstrumentPatch`]). `V` is the
/// voice that sounds one ([`InstrumentVoice`]).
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
/// 10. audio output 7: mono, the chorus's send to the reverb, a linear gain;
/// 11. event output: the replies, as SysEx7 packets on the node's Group.
///
/// # Tuning
///
/// An instrument starts in equal temperament with A4 (key 69) at 440 Hz (RP-020), or in the
/// table [`with_tuning`](Self::with_tuning) gives it. The MIDI Tuning Standard's messages on the
/// event input change it while it plays: a dump stores for the notes to come, and a real-time
/// change moves the sounding ones too. Rhythm Channels take no key tuning, and Master Tuning
/// adds on top.
///
/// The given table is tuning program 0 of bank 0, which every channel plays until it selects
/// another. It is part of how the instrument is built, so every `prepare` stores it anew, and
/// what messages stored before is gone.
///
/// - A System Reset returns the instrument to how it was built: program 0 of bank 0 holds the
///   table again and every channel plays it. Other programs stay as messages left them.
/// - A General MIDI System On or Off puts every channel in equal temperament, as General MIDI 2
///   asks of its initial status, and keeps the programs. A channel plays the table again once it
///   selects it (Tuning Program Select, RPN 00/03, value 0), or once a message stores into
///   program 0.
/// - A message that stores into program 0 of bank 0 replaces the table like any other, also one
///   that returns it to equal temperament, as a clip player does at a jump for a program its
///   clip stored into.
///
/// # Events
///
/// Each event acts from its own frame: a note starts at exactly that frame. The node reads the
/// packets of one Group (the first, unless it is told another): the channel voice messages of
/// every channel, or of one, in MIDI 2.0 or, translated by the allocator's receiver, MIDI 1.0.
/// Whatever the channel, it reads the Group's Universal System Exclusive messages (to its device
/// ID or to all devices), Active Sensing (more than 330 ms with no message of the Group then
/// turns every voice off, at the first frame past that time) and System Reset.
///
/// # Replies
///
/// A Bulk Tuning Dump Request, with or without a bank, to the node's device ID or to all devices
/// is answered with the dump (MIDI Tuning Updated Specification p.2), from the node's device ID,
/// on the event output at the request's frame. Every packet of it is at that frame, in order: the
/// port's rate counts events in a span of the graph's largest block, so a reply of 68 packets
/// fits whatever that block is, and no reply is left half sent when the next request arrives.
/// The output carries nothing else.
///
/// At most [`REPLIES_PER_BLOCK`] replies go out in any span of the graph's largest block. A
/// request past that is not answered, and is counted in
/// [`InstrumentReadings::unsent_replies`].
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
/// The fading note follows no later message but System Reset, which silences it at once. Its
/// voice renders the fade with its channel's state and key controls as the note last had them.
/// A voice silenced before it gave a frame has nothing to fade.
///
/// # Level and sends
///
/// Each voice is stereo, and writes what it sends to the reverb and the chorus
/// ([`InstrumentVoice`]). What its channel's controllers do to the sound is the voice's:
/// [`SynthVoice`](crate::SynthVoice) places its signal by a
/// [`ChannelStrip`](crate::ChannelStrip), which has General MIDI 2's Volume, Expression, Pan,
/// send levels and Key-Based Instrument Control. General MIDI 2 has one reverb and one chorus
/// for the whole device, so each send output is the sum of what the voices send. The effects
/// are the graph's nodes, wired after the send outputs.
///
/// Master Volume is over every voice's three outputs, by General MIDI 2's square law (section
/// 4.1). Master Balance (MIDI 1.0 Detailed Specification p.57) is over the left and right of
/// each of them: below the centre the right side gets quieter and above it the left, by
/// [`balance_gains`](tutti_general_midi::master::balance_gains), and an end silences the far
/// side. What an effect carries from one side to the other is the effect's. A change of either
/// reaches a sounding note in [`GAIN_RAMP`]; a new note is at it at once. The level cell is
/// over all three outputs too.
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
/// use tutti_nodes_instrument::{Instrument, MelodicPatch, SynthVoice};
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
    tuning: Option<KeyTable>,
    unsent_replies: SharedCounter<Losses>,
    missing: SharedCounter<Losses>,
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

impl<V: InstrumentVoice, P: InstrumentPatch<V>> Instrument<V, P> {
    /// An instrument of `rules.polyphony` voices like `voice`, which start as `patch` says, at a
    /// level of 1, and the cells that move it. `rules.device` is the Device ID of its Universal
    /// System Exclusive messages.
    #[must_use]
    pub fn new(rules: VoiceConfig, patch: P, voice: V) -> (Self, InstrumentControls) {
        let controls = InstrumentControls {
            level: Param::new(Amplitude::UNITY),
            readings: InstrumentReadings {
                unsent_replies: SharedCounter::new(),
                missing: SharedCounter::new(),
            },
        };
        let node = Self {
            rules,
            patch,
            voice,
            level: controls.level.clone(),
            group: Group::MIN,
            channel: None,
            tuning: None,
            unsent_replies: controls.readings.unsent_replies.clone(),
            missing: controls.readings.missing.clone(),
        };
        (node, controls)
    }

    /// The instrument reading the messages of `group` (the first Group without this).
    #[must_use]
    pub const fn with_group(mut self, group: Group) -> Self {
        self.group = group;
        self
    }

    /// The instrument starting in the tuning `table`: a key's note sounds at the pitch its word
    /// names, and a key whose word is "no change" at equal temperament with A4 at 440 Hz.
    /// [Tuning](Self#tuning) says what keeps it and what replaces it.
    ///
    /// A table is built from pitches by [`KeyTable::from_pitches`], which refuses a pitch no
    /// word names. Twelve equal steps with A4 at 432 Hz put key 0 below note 0, so such a key
    /// is given `None` and left at "no change":
    ///
    /// ```
    /// use core::num::NonZeroUsize;
    /// use tutti_music::{KeyMapping, Temperament};
    /// use tutti_nodes_instrument::{Instrument, MelodicPatch, SynthVoice};
    /// use tutti_universal_sysex::tuning::{FrequencyData, KeyTable};
    /// use tutti_units::{Cents, PositiveHz};
    /// use tutti_voice_allocation::VoiceConfig;
    ///
    /// // A scale, and which key plays which degree: degree 0 on middle C, A4 at 432 Hz.
    /// let scale = Temperament::equal(12, Cents::new(1200.0))?;
    /// let keys = KeyMapping::linear(60, 69, PositiveHz::new(432.0).unwrap())?;
    /// let table = KeyTable::from_pitches(|key| {
    ///     keys.pitch(&scale, key.get())
    ///         .filter(|&pitch| FrequencyData::checked_nearest(pitch).is_some())
    /// })?;
    ///
    /// let (voice, _controls) = SynthVoice::new();
    /// let rules = VoiceConfig::poly(NonZeroUsize::new(32).unwrap());
    /// let (instrument, _level) = Instrument::new(rules, MelodicPatch, voice);
    /// let instrument = instrument.with_tuning(table);
    /// # let _ = instrument;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub const fn with_tuning(mut self, table: KeyTable) -> Self {
        self.tuning = Some(table);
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

impl<F: Float, V: InstrumentVoice, P: InstrumentPatch<V>> Node<F> for Instrument<V, P> {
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
        let packets = FixedRate::new(REPLIES_PER_BLOCK as u32 * REPLY_PACKETS);
        let reply = ports.event_output(RelativeRate::new(packets.unwrap_or(FixedRate::ZERO)));
        let block = config.max_block().get();
        let mut voice = self.voice.clone();
        voice.prepare(rate);
        // `as` saturates, and a rate is positive.
        let steps = Samples::new((GAIN_RAMP.get() * rate.get()).round() as usize);
        let mut number = 0;
        let mut table = VoiceTable::new(self.rules, || {
            let mut voice = voice.clone();
            voice.number(number);
            number += 1;
            Played::new(voice, steps)
        });
        store_tuning(&mut table, self.tuning);
        let heard_as = table.allocator().channels();
        let span = block.max(CUT_FADE.get());
        let patch = self.patch.reader(cx, self.rules.polyphony)?;
        let core = Core {
            events,
            level,
            outs,
            input: InputReader::new(self.group, self.rules.device),
            clock: FrameClock::new(rate),
            channel: self.channel,
            table,
            tuning: self.tuning,
            note: core::array::from_fn(|_| vec![F::ZERO; span]),
            heard_as,
            fade: CutFade::new(CUT_FADE),
            mix: core::array::from_fn(|_| vec![F::ZERO; block]),
            settings,
            setting: [F::ZERO; EFFECT_OUTPUTS],
            controls: core::array::from_fn(|_| vec![F::ZERO; block]),
            reply,
            replies: ArrayVec::new(),
            replied: [None; REPLIES_PER_BLOCK],
            window: block as u64,
            group: self.group,
            unsent_replies: self.unsent_replies.clone(),
            missing: self.missing.clone(),
            float: PhantomData,
        };
        Ok(ports.finish(InstrumentProcessor { patch, core }))
    }
}

struct InstrumentProcessor<F, V: InstrumentVoice, R> {
    patch: R,
    core: Core<F, V>,
}

/// The processor, but for its patch.
struct Core<F, V: InstrumentVoice> {
    events: EventInput,
    level: Control<Amplitude>,
    outs: [AudioOutput; OUTPUTS],
    input: InputReader,
    clock: FrameClock,
    channel: Option<MidiChannel>,
    table: VoiceTable<Played<V>>,
    /// The tuning the instrument was built with, stored again at a System Reset.
    tuning: Option<KeyTable>,
    /// One voice's planes: its block, or the frames of one note fading out.
    note: [Vec<F>; PLANES],
    /// Each channel's state when it was last read for its notes, which a fade renders with.
    heard_as: [ControllerState; CHANNELS],
    /// The notes silenced at once, still fading out.
    fade: CutFade<F, PLANES>,
    /// The voices summed on each plane of the outputs, before the level.
    mix: [Vec<F>; PLANES],
    /// The control outputs of the effect settings.
    settings: [AudioOutput; EFFECT_OUTPUTS],
    /// What each gives from the frame reached.
    setting: [F; EFFECT_OUTPUTS],
    /// The block of each.
    controls: [Vec<F>; EFFECT_OUTPUTS],
    reply: EventOutput,
    /// The replies of this block, each with its offset in it.
    replies: ArrayVec<(Samples, Addressed), REPLIES_PER_BLOCK>,
    /// The output frames of the last replies taken, oldest first.
    replied: [Option<u64>; REPLIES_PER_BLOCK],
    /// The graph's largest block, the span the replies are counted over.
    window: u64,
    group: Group,
    unsent_replies: SharedCounter<Losses>,
    missing: SharedCounter<Losses>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float, V: InstrumentVoice> Core<F, V> {
    /// Aims each note at the Master Volume and Balance, and the control outputs at what the effects have,
    /// and keeps what each channel and key are now for a fade to render with.
    fn aim(&mut self) {
        let allocator = self.table.allocator();
        self.setting = effects::outputs(allocator.reverb(), allocator.chorus()).map(F::from_design);
        self.heard_as = allocator.channels();
        self.table.retain(|played, allocator| {
            let volume = master::gain(allocator.master()).get();
            played.aim(master::side_gains(allocator.master()).map(|side| volume * side.get()));
            played.key_controls = allocator.key_controls(played.channel, played.key);
            played.key_pan = allocator.key_pan(played.channel, played.key);
            true
        });
    }

    /// Keeps `reply`, asked for at output frame `frame`, `offset` into the block, to be sent,
    /// unless [`REPLIES_PER_BLOCK`] were taken in the span of a largest block that ends there.
    fn take_reply(&mut self, reply: Addressed, offset: Samples, frame: u64) {
        let free = self.replied[0].is_none_or(|at| frame - at >= self.window);
        if free && self.replies.try_push((offset, reply)).is_ok() {
            self.replied.rotate_left(1);
            self.replied[REPLIES_PER_BLOCK - 1] = Some(frame);
        } else {
            self.unsent_replies.add(Losses::refused(1));
        }
    }

    /// Reads one packet at output frame `frame`, and returns the reply it asks for.
    fn read(
        &mut self,
        ump: Ump,
        frame: u64,
        patch: &dyn Patch,
        context: &V::Context,
        feed: &mut dyn VoiceFeed<V>,
    ) -> Option<Addressed> {
        let input = self.input.read(ump)?;
        let now = self.clock.instant(frame);
        if input == Input::ActiveSensing {
            self.table.receive_active_sensing(now, context);
            return None;
        }
        self.table.receive_other(now, context);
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
                    table,
                    note,
                    heard_as,
                    fade,
                    ..
                } = self;
                return table.apply_universal_silencing(addressed, context, |played| {
                    fade_out(fade, note, &sounding, heard_as, played, context, feed);
                });
            }
            Input::SystemReset => {
                self.table.reset();
                store_tuning(&mut self.table, self.tuning);
                self.fade.clear();
                return None;
            }
            Input::Midi1(channel, message) if reads(channel) => {
                // `None` is part of a sequence that is not complete.
                (channel, self.table.translate(channel, message)?)
            }
            Input::Midi2(channel, message) if reads(channel) => (channel, message),
            _ => return None,
        };
        let Self {
            table,
            note,
            heard_as,
            fade,
            ..
        } = self;
        table.receive_silencing(channel, message, patch, context, |played| {
            fade_out(fade, note, &sounding, heard_as, played, context, feed);
        });
        None
    }

    /// Renders the frames `range` of the block that starts at output frame `first` into the mix,
    /// with no event inside them, turning the voices off at the frame the input has been silent
    /// too long. A silence ends at most once between two events.
    fn render(
        &mut self,
        first: u64,
        range: Range<usize>,
        context: &V::Context,
        feed: &mut dyn VoiceFeed<V>,
    ) {
        let mut start = range.start;
        if let Some(deadline) = self.table.allocator().deadline() {
            let timeout = self.clock.frame(deadline);
            if timeout < first + range.end as u64 {
                // Before the range's end, so it fits in `usize`.
                let at = (timeout.saturating_sub(first) as usize).max(start);
                self.render_span(start..at, context, feed);
                self.table
                    .on_timeout(self.clock.instant(first + at as u64), context);
                self.aim();
                start = at;
            }
        }
        self.render_span(start..range.end, context, feed);
    }

    /// Renders `span` in the pieces `feed` asks for, feeding the voices before each.
    fn render_span(
        &mut self,
        span: Range<usize>,
        context: &V::Context,
        feed: &mut dyn VoiceFeed<V>,
    ) {
        let length = feed.piece().map_or(usize::MAX, NonZeroUsize::get);
        let mut from = span.start;
        loop {
            let to = span.end.min(from.saturating_add(length));
            feed.before(&mut self.table.voices_mut().map(|played| &mut played.voice));
            self.render_piece(from..to, context, feed);
            from = to;
            if from >= span.end {
                break;
            }
        }
    }

    /// Sums the voices over `span`, each at its master gains, and frees those that ended.
    fn render_piece(
        &mut self,
        span: Range<usize>,
        context: &V::Context,
        feed: &mut dyn VoiceFeed<V>,
    ) {
        let frames = span.len();
        let Self {
            table,
            note,
            mix,
            fade,
            setting,
            controls,
            missing,
            ..
        } = self;
        for (control, &value) in controls.iter_mut().zip(setting.iter()) {
            control[span.clone()].fill(value);
        }
        let mut mix = mix.each_mut().map(|plane| &mut plane[span.clone()]);
        for plane in &mut mix {
            plane.fill(F::ZERO);
        }
        table.retain(|played, allocator| {
            played.heard |= frames > 0;
            let channel = VoiceChannel::new(
                Modulation::from_channel(allocator, played.channel),
                allocator.channel(played.channel),
                allocator,
                played.channel,
                played.key,
            );
            let planes = render_voice(&mut played.voice, &channel, context, note, frames, feed);
            let now = played.voice.missing();
            if now > played.missing {
                let late = (now.get() - played.missing.get()) as u64;
                missing.add(Losses::lost(late));
                played.missing = now;
            }
            let master = played
                .master
                .each_mut()
                .map(|side| side.block(Samples::new(frames)));
            // The planes are left and right in turn.
            for (index, (mix, plane)) in mix.iter_mut().zip(planes).enumerate() {
                let side = &master[index % 2];
                let moving = side.blended().get().min(mix.len()).min(plane.len());
                let steady = F::from_design(side.target());
                let (sum_moving, sum_steady) = mix.split_at_mut(moving);
                let (plane_moving, plane_steady) = plane.split_at(moving);
                for (frame, (sum, &sample)) in sum_moving.iter_mut().zip(plane_moving).enumerate() {
                    *sum += sample * F::from_design(side.value_at(frame));
                }
                for (sum, &sample) in sum_steady.iter_mut().zip(plane_steady) {
                    *sum += sample * steady;
                }
            }
            !played.voice.is_at_rest()
        });
        fade.mix_into(mix);
    }
}

/// Puts the tuning an instrument was built with, if any, in program 0 of bank 0 of `table`,
/// which every channel then plays.
fn store_tuning<V: NoteVoice>(table: &mut VoiceTable<V>, tuning: Option<KeyTable>) {
    if let Some(tuning) = tuning {
        // Every capacity has program 0 of bank 0.
        let stored = table.store_tuning(U7::MIN, U7::MIN, tuning);
        debug_assert!(stored.is_ok(), "no tuning program 0 of bank 0");
    }
}

/// Renders the next `frames` frames of `voice` into `planes`, which are zeroed first, and
/// returns them.
fn render_voice<'a, F: Float, V: InstrumentVoice>(
    voice: &mut V,
    channel: &VoiceChannel<'_>,
    context: &V::Context,
    planes: &'a mut [Vec<F>; PLANES],
    frames: usize,
    feed: &mut dyn VoiceFeed<V>,
) -> [&'a [F]; PLANES] {
    let mut planes = planes.each_mut().map(|plane| &mut plane[..frames]);
    for plane in &mut planes {
        plane.fill(F::ZERO);
    }
    let [
        main_left,
        main_right,
        reverb_left,
        reverb_right,
        chorus_left,
        chorus_right,
    ] = planes.each_mut().map(|plane| &mut **plane);
    feed.around(voice, &mut |voice| {
        voice.render(
            channel,
            context,
            VoiceOutputs {
                main: [&mut *main_left, &mut *main_right],
                reverb: [&mut *reverb_left, &mut *reverb_right],
                chorus: [&mut *chorus_left, &mut *chorus_right],
            },
        );
    });
    planes.map(|plane| &*plane)
}

/// Adds the note `played` sounds to the fades, as its channel had it and at the gain it has,
/// before its voice is taken from it. A note that gave no frame has nothing to fade.
fn fade_out<F: Float, V: InstrumentVoice>(
    fade: &mut CutFade<F, PLANES>,
    note: &mut [Vec<F>; PLANES],
    sounding: &[Modulation; CHANNELS],
    heard_as: &[ControllerState; CHANNELS],
    played: &mut Played<V>,
    context: &V::Context,
    feed: &mut dyn VoiceFeed<V>,
) {
    if !played.heard {
        return;
    }
    let index = played.channel.index();
    let channel = VoiceChannel {
        modulation: sounding[index],
        controllers: &heard_as[index],
        key_controls: played.key_controls,
        key_pan: played.key_pan,
    };
    let voice = &mut played.voice;
    let planes = render_voice(voice, &channel, context, note, CUT_FADE.get(), feed);
    // A copy reads the gains from this frame on; the note's own are aimed anew.
    let mut master = played.master;
    let master = master.each_mut().map(|side| side.block(CUT_FADE));
    fade.add(planes, |plane, frame| master[plane % 2].value_at(frame));
}

impl<F: Float, V: InstrumentVoice, R: PatchReader<V>> Processor<F>
    for InstrumentProcessor<F, V, R>
{
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let Self { patch, core } = self;
        patch.read(|patch, context, feed| core.process(io, patch, context, feed));
        patch.report(core.table.iter().map(|played| &played.voice));
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.patch.wakes()
    }
}

impl<F: Float, V: InstrumentVoice> Core<F, V> {
    fn process(
        &mut self,
        io: &mut Io<'_, '_, F>,
        patch: &dyn Patch,
        context: &V::Context,
        feed: &mut dyn VoiceFeed<V>,
    ) {
        let first = io.output_frame().get();
        let frames = io.block_frames().get();
        for (range, events) in io.event_input(self.events).segments() {
            if !events.is_empty() {
                let frame = first + range.start as u64;
                for event in events {
                    if let Some(reply) = self.read(*event.value, frame, patch, context, feed) {
                        self.take_reply(reply, Samples::new(range.start), frame);
                    }
                }
                self.aim();
            }
            self.render(first, range, context, feed);
        }
        if !self.replies.is_empty() {
            let mut out = io.event_output(self.reply);
            for (offset, reply) in self.replies.drain(..) {
                let payload = reply.payload();
                let packets =
                    sysex7::Packets::from_part(self.group, payload.as_slice(), Form::Complete);
                for packet in packets {
                    // The port's rate has room for every reply taken.
                    let pushed = out.push_at(offset, packet);
                    debug_assert!(pushed.is_ok(), "a reply past the port's rate");
                }
            }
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
