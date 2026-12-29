//! The instrument node.

use arrayvec::ArrayVec;
use core::fmt;
use core::marker::PhantomData;
use core::num::NonZeroUsize;
use core::ops::Range;
use tutti_buffers::{ChannelCount, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_interpolation::{Offset, Ramp, RampBlock};
use tutti_dsp_splice::{Entry, Splice};
use tutti_general_midi::master;
use tutti_graph_controls::{Control, Ports};
use tutti_graph_node::{
    AudioOutput, BackgroundWork, Declaration, EventInput, EventOutput, FixedRate, Io, Node,
    PrepareContext, PrepareError, Processor, RelativeRate,
};
use tutti_param::{Controls, Param};
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_ump::midi1::{MidiChannel, U7};
use tutti_ump::{Form, Group, Ump, sysex7};
use tutti_units::{Amplitude, Frame, Losses, Samples, Seconds};
use tutti_universal_sysex::tuning::KeyTable;
use tutti_voice_allocation::{
    Addressed, ChannelSettings, FrameClock, Input, InputReader, NoteVoice, Patch, ReadPacket,
    VoiceAllocator, VoiceConfig, VoiceTable,
};

use crate::channel::VoiceChannel;
use crate::effects::{self, EFFECT_OUTPUTS};
use crate::modulation::Modulation;
use crate::patch::{InstrumentPatch, PatchReader, VoiceFeed};
use crate::played::Played;
use crate::voice::{InstrumentVoice, VoiceOutputs};

/// The time over which a sounding note glides to a new volume or pan, 5 ms.
///
/// This covers Master Volume and Master Balance messages. Through a
/// [`ChannelStrip`](crate::ChannelStrip) it also covers Volume, Expression, Pan, the send levels
/// and Key-Based Instrument Control.
pub const GAIN_RAMP: Seconds = Seconds::new(0.005);

/// The number of frames over which a note silenced at once fades out.
///
/// That is 5.3 ms at 48 kHz and 5.8 ms at 44.1 kHz. See
/// [Stealing and cuts](Instrument#stealing-and-cuts).
pub const CUT_FADE: Samples = Samples::new(256);

/// The highest [`level`](InstrumentControls::level) that is used, a linear gain of one million (120
/// dB).
///
/// A larger value counts as this one, so the output of an `f32` graph stays finite.
pub const MAX_LEVEL: f64 = 1.0e6;

/// The most replies an [`Instrument`] sends in any span as long as the graph's largest block.
///
/// The replies answer [Universal System Exclusive](Instrument#replies) requests.
pub const REPLIES_PER_BLOCK: usize = 4;

/// The SysEx7 packets of the longest reply.
const REPLY_PACKETS: u32 = tutti_universal_sysex::receiver::Receiver::<u8>::MAX_REPLY_LEN
    .div_ceil(sysex7::Packet::CAPACITY) as u32;

const CHANNELS: usize = 16;

/// The planes of the outputs: left and right of the main output, the reverb send and the chorus
/// send.
const PLANES: usize = 6;

/// The stereo pairs among them.
const OUTPUTS: usize = PLANES / 2;

/// The controls of an [`Instrument`].
///
/// Keep them when the node goes into the graph. Clones are the same controls, so any thread can
/// have one.
#[derive(Clone, Debug, Controls)]
pub struct InstrumentControls {
    /// The volume of the whole output, as a linear gain: 1 changes nothing. 1 at first.
    ///
    /// A new value is read at the next block and reached in a straight line over [`GAIN_RAMP`],
    /// in linear gain, so it does not click. With no note sounding it is there at once, as it is at
    /// the first block. A signal on the node's control input is added to the value on its way, in
    /// decibels, at every frame, with no glide of its own; a NaN or an infinity there is ignored.
    pub level: Param<Amplitude>,
    #[controls(skip)]
    loss_readers: LossReaders,
}

impl InstrumentControls {
    /// Returns what the instrument has been short of or has left out, since it was made.
    ///
    /// Read it from any thread.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_instrument::{Instrument, InstrumentLosses, MelodicPatch, SynthVoice};
    /// use tutti_voice_allocation::VoiceConfig;
    ///
    /// let (voice, _sound) = SynthVoice::new();
    /// let (_node, controls) = Instrument::new(VoiceConfig::default(), MelodicPatch, voice);
    /// // Nothing has played, so nothing is lost.
    /// assert_eq!(controls.losses(), InstrumentLosses::default());
    /// ```
    #[must_use]
    pub fn losses(&self) -> InstrumentLosses {
        InstrumentLosses {
            unsent_replies: self.loss_readers.unsent_replies.get(),
            missing: self.loss_readers.missing.get(),
        }
    }
}

/// What an [`Instrument`] has been short of or has left out, since it was made.
///
/// The counts only grow.
///
/// # Examples
///
/// See [`InstrumentControls::losses`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct InstrumentLosses {
    /// Replies not sent because [`REPLIES_PER_BLOCK`] had gone out, counted as `refused`.
    pub unsent_replies: Losses,
    /// Frames the voices played without their data: the sum of [`InstrumentVoice::missing`] over
    /// the voices. A streamed sample whose page was late is one cause.
    pub missing: Samples,
}

/// The readers of what an [`Instrument`] has lost.
#[derive(Clone, Debug)]
struct LossReaders {
    unsent_replies: SharedCounter<Losses>,
    missing: SharedCounter<Samples>,
}

/// The settings an [`Instrument`] is made with.
///
/// A [`VoiceConfig`] converts into one, with every other setting at its default, so a
/// constructor takes either. Where you need more, start from the default and change what you need:
///
/// ```
/// use tutti_nodes_instrument::InstrumentConfig;
/// use tutti_ump::Group;
/// use tutti_ump::midi1::MidiChannel;
///
/// // The messages of channel 1 of the second Group alone.
/// let config = InstrumentConfig {
///     group: Group::new(1).unwrap(),
///     channel: Some(MidiChannel::new(0).unwrap()), // counted from 0
///     ..InstrumentConfig::default()
/// };
/// assert_eq!(InstrumentConfig::default().group, Group::MIN);
/// # let _ = config;
/// ```
///
/// A tuning is a table of pitches. Twelve equal steps with A4 at 432 Hz, built by
/// [`KeyTable::from_pitches`], which refuses a pitch no entry can name. Key 0 falls below note 0
/// here, so it is given `None` and stays at "no change":
///
/// ```
/// use tutti_music::{KeyMapping, Temperament};
/// use tutti_nodes_instrument::InstrumentConfig;
/// use tutti_universal_sysex::tuning::{FrequencyData, KeyTable};
/// use tutti_units::{Cents, PositiveHz};
///
/// // A scale, and which key plays which degree: degree 0 on middle C, A4 at 432 Hz.
/// let scale = Temperament::equal(12, Cents::new(1200.0))?;
/// let keys = KeyMapping::linear(60, 69, PositiveHz::new(432.0).unwrap())?;
/// let table = KeyTable::from_pitches(|key| {
///     keys.pitch(&scale, key.get())
///         .filter(|&pitch| FrequencyData::checked_nearest(pitch).is_some())
/// })?;
/// let config = InstrumentConfig {
///     tuning: Some(table),
///     ..InstrumentConfig::default()
/// };
/// # let _ = config;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct InstrumentConfig {
    /// Which note goes to which voice: how many sound at once (the *polyphony*), mono and legato,
    /// pedals and the like. Its [`device`](VoiceConfig::device) is the device ID of the
    /// instrument's Universal System Exclusive messages.
    pub voices: VoiceConfig,
    /// The Group (a set of 16 MIDI channels) whose messages the instrument reads, the first by
    /// default.
    pub group: Group,
    /// The one channel whose channel voice messages the instrument plays, or `None`, the default,
    /// for every channel of its Group.
    pub channel: Option<MidiChannel>,
    /// The tuning the instrument starts in: a key sounds at the pitch its entry names, and a key
    /// whose entry is "no change" at equal temperament with A4 at 440 Hz. `None`, the default, is
    /// equal temperament for every key. [Tuning](Instrument#tuning) says what keeps the table and
    /// what replaces it.
    pub tuning: Option<KeyTable>,
}

impl Default for InstrumentConfig {
    fn default() -> Self {
        Self::from(VoiceConfig::default())
    }
}

impl From<VoiceConfig> for InstrumentConfig {
    fn from(voices: VoiceConfig) -> Self {
        Self {
            voices,
            group: Group::MIN,
            channel: None,
            tuning: None,
        }
    }
}

/// An instrument: MIDI notes in, stereo sound out.
///
/// It also gives the stereo feeds of a reverb and a chorus (the *sends*) and the signals that set
/// those effects.
///
/// To make one, choose three things:
///
/// - the [`InstrumentConfig`], such as how many notes can sound at once (the *polyphony*);
/// - the *patch* `P`, which says which voices a note starts, such as
///   [`MelodicPatch`](crate::MelodicPatch) ([`InstrumentPatch`]);
/// - the *voice* `V`, which makes the sound of one note, such as [`SynthVoice`](crate::SynthVoice)
///   ([`InstrumentVoice`]).
///
/// Which note goes to which voice follows the rules of `tutti-voice-allocation`'s [`VoiceTable`]:
/// pedals, mono and legato, pitch bend, tuning, per-note values and MPE zones.
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | event input 0 | MIDI messages, as packets |
/// | audio input 0 | the level control input, mono: decibels to add to the level |
/// | audio output 0 | the notes, stereo |
/// | audio output 1 | the reverb send, stereo |
/// | audio output 2 | the chorus send, stereo |
/// | audio output 3 | the Reverb Time, mono, in seconds to add |
/// | audio output 4 | the chorus's Mod Rate, mono, in octaves to add |
/// | audio output 5 | the chorus's Mod Depth, mono, in seconds to add |
/// | audio output 6 | the chorus's Feedback, mono, to add to the feedback |
/// | audio output 7 | the chorus's send to the reverb, mono, a linear gain |
/// | event output 0 | [replies](#replies), as SysEx7 packets on the node's Group |
///
/// # Latency, tail and idle
///
/// The node has no latency: a note starts at the exact frame of its Note On. After a Note Off a
/// note keeps sounding for as long as its voice takes to end.
///
/// The node reports idle after a block in which no voice and no fading note sounded and none is
/// left. Its audio outputs 0 to 2 then stay silent, and each effect signal stays where it is, until
/// an event arrives. A new level also wakes the node.
///
/// # Examples
///
/// Run the node alone, with a Note On at frame 100:
///
/// ```
/// use tutti_events::Timed;
/// use tutti_nodes_instrument::{Instrument, MelodicPatch, SynthVoice};
/// use tutti_ump::midi1::channel_voice::{self, NoteNumber};
/// use tutti_ump::midi1::{MidiChannel, U7};
/// use tutti_ump::{Address, Group, Message, Ump};
/// use tutti_voice_allocation::VoiceConfig;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
///
/// let (voice, _sound) = SynthVoice::new();
/// let (mut instrument, _volume) = Instrument::new(VoiceConfig::default(), MelodicPatch, voice);
/// let mut rig = NodeRig::prepare(&mut instrument, RenderConfig::default())?;
/// let [midi] = rig.declaration().event_inputs().indices()?;
/// let [notes, reverb, chorus, ..] = rig.declaration().audio_outputs().indices::<8>()?;
///
/// let channel = Address { group: Group::MIN, channel: MidiChannel::new(0).unwrap() };
/// let press = channel_voice::Message::note_on(NoteNumber::new(69).unwrap(), U7::new(100).unwrap());
/// let note_on = Ump::from(Message::midi1(channel, press));
/// let block = Samples::new(512);
/// let at = Samples::new(100);
/// rig.event_input_mut(midi).events_mut(block).push(Timed { offset: at, value: note_on })?;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(block, start)?;
///
/// let dry = rig.audio_output(notes).plane(0);
/// assert!(dry[..100].iter().all(|&x| x == 0.0)); // nothing before the Note On
/// assert!(dry[100..].iter().any(|&x| x != 0.0));
///
/// // A channel starts with a reverb send of 40 out of 127, and no chorus send.
/// let wet = rig.audio_output(reverb).plane(0);
/// assert!(dry.iter().zip(wet).all(|(&d, &w): (&f32, &f32)| (w - d * 40.0 / 127.0).abs() < 1e-6));
/// assert!(rig.audio_output(chorus).plane(0).iter().all(|&x| x == 0.0));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// The [crate page](crate#examples) has one in a graph.
///
/// # Messages it reads
///
/// Each message acts from its own frame.
///
/// The node reads the channel voice messages of one Group (a set of 16 channels),
/// [`InstrumentConfig::group`]. It reads every channel, or the one [`InstrumentConfig::channel`]
/// names. MIDI 2.0 messages are read as they are, and MIDI 1.0 ones are translated by the
/// allocator's receiver.
///
/// Whatever the channel setting, it also reads these from its Group:
///
/// - Universal System Exclusive messages to its device ID, or to all devices;
/// - Active Sensing: after more than 330 ms with no message of the Group, every voice is turned
///   off, at the first frame past that time;
/// - System Reset.
///
/// # Tuning
///
/// A key starts in equal temperament with A4 (key 69) at 440 Hz (RP-020), or in the table of
/// [`InstrumentConfig::tuning`].
///
/// The MIDI Tuning Standard's messages change the tuning while the instrument plays. A dump stores
/// a tuning for the notes to come, and a real-time change moves the sounding notes too. Rhythm
/// Channels (drums) take no key tuning. Master Tuning adds on top.
///
/// The table of the config is tuning program 0 of bank 0, which every channel plays until
/// it selects another. Every `prepare` stores it anew, so what messages stored before is gone.
///
/// - A System Reset returns to how the instrument was built: program 0 of bank 0 has the table
///   again and every channel plays it. Other programs stay as messages left them.
/// - A General MIDI System On or Off puts every channel in equal temperament, as General MIDI 2
///   asks of its initial status, and keeps the programs. A channel plays the table again once it
///   selects it (Tuning Program Select, RPN 00/03, value 0), or once a message stores into program
///   0.
/// - A message that stores into program 0 of bank 0 replaces the table like any other. This
///   includes one that returns it to equal temperament, as a clip player does at a jump for a
///   program its clip stored into.
///
/// # Replies
///
/// A Bulk Tuning Dump Request, with or without a bank, to the node's device ID or to all devices is
/// answered with the dump (MIDI Tuning Updated Specification p.2). The reply goes out on the event
/// output, from the node's device ID, at the frame of the request. The output carries nothing else.
///
/// All packets of a reply are at that frame, in order. The port's rate counts events in a span of
/// the graph's largest block, so a reply of 68 packets fits whatever that block is. No reply is
/// left half sent when the next request arrives.
///
/// At most [`REPLIES_PER_BLOCK`] replies go out in any such span. A request past that is not
/// answered and is counted in [`InstrumentLosses::unsent_replies`].
///
/// # Stealing and cuts
///
/// A note silenced at once fades in a straight line to silence over [`CUT_FADE`] frames, at the
/// volume and pan its channel had then, so the output does not step. This happens to:
///
/// - the note whose voice a new note takes (*stealing*). The new note starts at its own frame,
///   beside the fading one;
/// - every note of a channel on All Sound Off, whatever its release time and whatever pedal keeps
///   it. MIDI 1.0 asks for silence as soon as possible, and General MIDI 2 for no click (section
///   3.5.1);
/// - a note of a Rhythm Channel that another of its exclusive group mutes (section 2.8.1);
/// - every note on GM2 System On or GM1 System On (section 4.9).
///
/// General MIDI 2 asks for 32 voices and does not say which gives way, or how (section 2.2). This
/// node fades the old note and does not delay the new one, since every note is heard at its own
/// frame.
///
/// A fading note follows no later message but System Reset, which silences it at once. Its voice
/// renders the fade with its channel's state and key controls as the note last had them. A voice
/// silenced before it gave a frame has nothing to fade.
///
/// # Volume, balance and sends
///
/// Each voice is stereo and writes its own reverb and chorus sends ([`InstrumentVoice`]). What a
/// channel's controllers do to the sound is up to the voice. [`SynthVoice`](crate::SynthVoice) uses
/// a [`ChannelStrip`](crate::ChannelStrip), with General MIDI 2's Volume, Expression, Pan, send
/// levels and Key-Based Instrument Control.
///
/// General MIDI 2 has one reverb and one chorus for the whole device, so each send output is the
/// sum of what the voices send. The effects are other nodes, wired after the send outputs.
///
/// Three things act on all three stereo outputs:
///
/// - Master Volume, by General MIDI 2's square law (section 4.1).
/// - Master Balance (MIDI 1.0 Detailed Specification p.57), on left and right: below the centre the
///   right side gets quieter and above it the left, by
///   [`balance_gains`](tutti_general_midi::master::balance_gains). An end silences the far side.
///   What an effect carries from one side to the other is the effect's.
/// - The [`level`](InstrumentControls::level) control.
///
/// A change of Master Volume or Balance reaches a sounding note over [`GAIN_RAMP`]; a new note is
/// at it at once.
///
/// # Effect settings
///
/// Global Parameter Control messages (sections 4.4 and 4.5) set the reverb's Type and Time and the
/// chorus's Type, Mod Rate, Mod Depth, Feedback and Send to Reverb. The node gives them as signals
/// on outputs 3 to 7, to wire to the control inputs of effect nodes.
///
/// Each signal is what the messages have changed from the initial status, in the unit of the
/// control input it is for. So set the effect's own control to
/// [`EffectSettings::initial`](crate::EffectSettings::initial), and wire:
///
/// - output 3 to the `low` decay input of an `Fdn` (or the decay input of a `Plate`), whose longest
///   decay is at least 9 s;
/// - outputs 4, 5 and 6 to the rate, depth and feedback inputs of a `SweptDelay`. Its centre is at
///   least 20 ms where every Mod Depth is to be whole, since value 127 is 20 ms either side;
/// - output 7 to the gain input of a `Vca` on the chorus's output. That goes to the reverb's input
///   beside the reverb send, and the graph adds the two.
///
/// A Type is heard as the parameters that selecting it sets: the specification's names are examples
/// of designs, not algorithms (section 4.4.1). A value changes at its message's frame. GM2 System
/// On, GM1 System On and System Reset return every signal to 0.
pub struct Instrument<V, P> {
    config: InstrumentConfig,
    patch: P,
    voice: V,
    level: Param<Amplitude>,
    unsent_replies: SharedCounterWriter<Losses>,
    missing: SharedCounterWriter<Samples>,
}

impl<V, P> fmt::Debug for Instrument<V, P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Instrument")
            .field("voices", &self.config.voices)
            .field("group", &self.config.group)
            .field("channel", &self.config.channel)
            .finish_non_exhaustive()
    }
}

impl<V: InstrumentVoice, P: InstrumentPatch<V>> Instrument<V, P> {
    /// Creates an instrument, and the controls that move it.
    ///
    /// It has `config.voices.polyphony` voices, each a clone of `voice`, and starts notes as
    /// `patch` says. Its level is 1. `config` is an [`InstrumentConfig`], or a [`VoiceConfig`]
    /// where every other setting is to be its default.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::num::NonZeroUsize;
    /// use tutti_nodes_instrument::{Instrument, MelodicPatch, SynthVoice};
    /// use tutti_units::Amplitude;
    /// use tutti_voice_allocation::VoiceConfig;
    ///
    /// // Eight notes at once, at half volume.
    /// let voices = VoiceConfig::poly(NonZeroUsize::new(8).unwrap());
    /// let (voice, _sound) = SynthVoice::new();
    /// let (_node, volume) = Instrument::new(voices, MelodicPatch, voice);
    /// volume.level.store(Amplitude::clamped(0.5));
    /// assert_eq!(volume.losses().unsent_replies.total(), 0);
    /// ```
    #[must_use]
    pub fn new(
        config: impl Into<InstrumentConfig>,
        patch: P,
        voice: V,
    ) -> (Self, InstrumentControls) {
        let config = config.into();
        let (unsent_writer, unsent_replies) = shared_counter();
        let (missing_writer, missing) = shared_counter();
        let controls = InstrumentControls {
            level: Param::new(Amplitude::UNITY),
            loss_readers: LossReaders {
                unsent_replies,
                missing,
            },
        };
        let node = Self {
            config,
            patch,
            voice,
            level: controls.level.clone(),
            unsent_replies: unsent_writer,
            missing: missing_writer,
        };
        (node, controls)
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
        let mut table = VoiceTable::new(self.config.voices, || {
            let mut voice = voice.clone();
            voice.number(number);
            number += 1;
            Played::new(voice, steps)
        });
        store_tuning(&mut table, self.config.tuning);
        let allocator = table.allocator();
        let acting_settings = every_channel(|channel| allocator.acting_channel(channel));
        let modulations = every_channel(|channel| Modulation::from_channel(allocator, channel));
        let span = block.max(CUT_FADE.get());
        let patch = self.patch.reader(cx, self.config.voices.polyphony)?;
        let core = Core {
            events,
            level,
            glide: Ramp::new(Amplitude::UNITY.get()).with_steps(steps),
            outs,
            input: InputReader::new(self.config.group, self.config.voices.device),
            clock: FrameClock::new(rate),
            channel: self.config.channel,
            table,
            tuning: self.config.tuning,
            note: core::array::from_fn(|_| vec![F::ZERO; span]),
            acting_settings,
            modulations,
            stale_channels: [false; CHANNELS],
            fade: core::array::from_fn(|_| Splice::with_fade_length(ChannelCount::MONO, CUT_FADE)),
            mix: core::array::from_fn(|_| vec![F::ZERO; block]),
            settings,
            effect_settings: [F::ZERO; EFFECT_OUTPUTS],
            controls: core::array::from_fn(|_| vec![F::ZERO; block]),
            reply,
            replies: ArrayVec::new(),
            replied: [None; REPLIES_PER_BLOCK],
            window: block as u64,
            group: self.config.group,
            unsent_replies: self.unsent_replies.clone(),
            missing: self.missing.clone(),
            float: PhantomData,
        };
        Ok(ports.finish(InstrumentProcessor { patch, core }))
    }

    fn take_work(&mut self) -> Option<Box<dyn BackgroundWork>> {
        self.patch.take_work()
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
    /// The level on its way to the knob's value.
    glide: Ramp<f64>,
    outs: [AudioOutput; OUTPUTS],
    input: InputReader,
    clock: FrameClock,
    channel: Option<MidiChannel>,
    table: VoiceTable<Played<V>>,
    /// The tuning the instrument was built with, stored again at a System Reset.
    tuning: Option<KeyTable>,
    /// One voice's planes: its block, or the frames of one note fading out.
    note: [Vec<F>; PLANES],
    /// Each channel's settings as they acted when it was last read, which its notes and fades
    /// render with.
    acting_settings: [ChannelSettings; CHANNELS],
    /// What each channel does to its notes, as of the last message.
    modulations: [Modulation; CHANNELS],
    /// The channels whose `acting_settings` is behind the allocator.
    stale_channels: [bool; CHANNELS],
    /// The notes silenced at once, still fading out, on each plane of the outputs.
    fade: [Splice<F>; PLANES],
    /// The voices summed on each plane of the outputs, before the level.
    mix: [Vec<F>; PLANES],
    /// The control outputs of the effect settings.
    settings: [AudioOutput; EFFECT_OUTPUTS],
    /// What each gives from the frame reached.
    effect_settings: [F; EFFECT_OUTPUTS],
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
    unsent_replies: SharedCounterWriter<Losses>,
    missing: SharedCounterWriter<Samples>,
    float: PhantomData<fn() -> F>,
}

impl<F: Float, V: InstrumentVoice> Core<F, V> {
    /// Retargets each note to the Master Volume and Balance, and the control outputs to what the
    /// effects have, and reads what its notes render with from each channel a message changed.
    fn retarget(&mut self) {
        let allocator = self.table.allocator();
        self.effect_settings =
            effects::outputs(allocator.reverb(), allocator.chorus()).map(F::from_design);
        for channel in MidiChannel::all() {
            if core::mem::take(&mut self.stale_channels[channel.index()]) {
                self.acting_settings[channel.index()] = allocator.acting_channel(channel);
            }
        }
        self.table.retain(|played, allocator| {
            let volume = master::gain(allocator.master()).get();
            played.retarget_master(
                master::side_gains(allocator.master()).map(|side| volume * side.get()),
            );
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
        let ReadPacket { timed_out, input } = self
            .input
            .read(ump, self.clock.instant(Frame::new(frame)))?;
        if timed_out {
            self.table.turn_voices_off(context);
            refresh(
                self.table.allocator(),
                &mut self.modulations,
                &mut self.stale_channels,
                false,
            );
        }
        let reads = |channel| self.channel.is_none_or(|own| own == channel);
        let (channel, message) = match input {
            Input::Universal(&addressed) => {
                let Self {
                    table,
                    note,
                    acting_settings,
                    modulations,
                    fade,
                    ..
                } = self;
                let reply = table.apply_universal_silencing(addressed, context, |played| {
                    fade_out(
                        fade,
                        note,
                        modulations,
                        acting_settings,
                        played,
                        context,
                        feed,
                    );
                });
                refresh(
                    self.table.allocator(),
                    &mut self.modulations,
                    &mut self.stale_channels,
                    false,
                );
                return reply;
            }
            Input::SystemReset => {
                self.table.reset();
                store_tuning(&mut self.table, self.tuning);
                self.fade.iter_mut().for_each(Splice::clear);
                refresh(
                    self.table.allocator(),
                    &mut self.modulations,
                    &mut self.stale_channels,
                    true,
                );
                return None;
            }
            Input::Midi1(channel, message) if reads(channel) => {
                // `None` is part of a sequence that is not complete, which may be a controller of
                // the channel all the same.
                let Some(message) = self.table.translate(channel, message) else {
                    refresh(
                        self.table.allocator(),
                        &mut self.modulations,
                        &mut self.stale_channels,
                        false,
                    );
                    return None;
                };
                (channel, message)
            }
            Input::Midi2(channel, message) if reads(channel) => (channel, message),
            _ => return None,
        };
        let Self {
            table,
            note,
            acting_settings,
            modulations,
            fade,
            ..
        } = self;
        table.receive_silencing(channel, message, patch, context, |played| {
            fade_out(
                fade,
                note,
                modulations,
                acting_settings,
                played,
                context,
                feed,
            );
        });
        refresh(
            self.table.allocator(),
            &mut self.modulations,
            &mut self.stale_channels,
            false,
        );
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
        if let Some(deadline) = self.input.deadline() {
            let timeout = self.clock.frame(deadline).get();
            if timeout < first + range.end as u64 {
                // Before the range's end, so it fits in `usize`.
                let at = (timeout.saturating_sub(first) as usize).max(start);
                self.render_span(start..at, context, feed);
                let now = self.clock.instant(Frame::new(first + at as u64));
                if self.input.on_timeout(now) {
                    self.table.turn_voices_off(context);
                    refresh(
                        self.table.allocator(),
                        &mut self.modulations,
                        &mut self.stale_channels,
                        false,
                    );
                }
                self.retarget();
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
        let length = feed.max_frames().map_or(usize::MAX, NonZeroUsize::get);
        let mut from = span.start;
        loop {
            let to = span.end.min(from.saturating_add(length));
            feed.before_render(&mut self.table.voices_mut().map(|played| &mut played.voice));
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
            effect_settings,
            controls,
            missing,
            modulations,
            acting_settings,
            ..
        } = self;
        for (control, &value) in controls.iter_mut().zip(effect_settings.iter()) {
            control[span.clone()].fill(value);
        }
        let mut mix = mix.each_mut().map(|plane| &mut plane[span.clone()]);
        for plane in &mut mix {
            plane.fill(F::ZERO);
        }
        table.retain(|played, allocator| {
            played.heard |= frames > 0;
            let channel = VoiceChannel::new(
                modulations[played.channel.index()],
                &acting_settings[played.channel.index()],
                allocator,
                played.channel,
                played.key,
            );
            let planes = render_voice(&mut played.voice, &channel, context, note, frames, feed);
            let now = played.voice.missing();
            if now > played.missing {
                missing.add(Samples::new(now.get() - played.missing.get()));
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
        for (fade, mix) in fade.iter_mut().zip(mix) {
            let composed = fade.compose_in_place(&mut PlanesMut::mono(mix));
            debug_assert!(composed.is_ok(), "a plane is one channel");
        }
    }
}

/// Reads again what each channel that the allocator's last call changed does to its notes, or
/// every channel for `all`, and marks it in `stale_channels` for the next retarget.
fn refresh(
    allocator: &VoiceAllocator,
    modulations: &mut [Modulation; CHANNELS],
    stale_channels: &mut [bool; CHANNELS],
    all: bool,
) {
    let changes = allocator.changes();
    let universal = changes.general_midi.universal;
    // These move every channel.
    let all =
        all || changes.general_midi.status || changes.zones || universal.master || universal.tuning;
    for channel in MidiChannel::all() {
        if all
            || universal.base.channels.contains(channel)
            || universal.routes.contains(channel)
            || changes.reset.contains(channel)
        {
            modulations[channel.index()] = Modulation::from_channel(allocator, channel);
            stale_channels[channel.index()] = true;
        }
    }
}

/// What `read` gives of each channel, by channel number.
fn every_channel<T>(read: impl Fn(MidiChannel) -> T) -> [T; CHANNELS] {
    core::array::from_fn(|index| read(MidiChannel::masked(index as u8)))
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
    feed.render_voice(voice, &mut |voice| {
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
    fade: &mut [Splice<F>; PLANES],
    note: &mut [Vec<F>; PLANES],
    modulations: &[Modulation; CHANNELS],
    acting_settings: &[ChannelSettings; CHANNELS],
    played: &mut Played<V>,
    context: &V::Context,
    feed: &mut dyn VoiceFeed<V>,
) {
    if !played.heard {
        return;
    }
    let index = played.channel.index();
    let channel = VoiceChannel {
        modulation: modulations[index],
        controllers: &acting_settings[index],
        key_controls: played.key_controls,
        key_pan: played.key_pan,
    };
    let voice = &mut played.voice;
    render_voice(voice, &channel, context, note, CUT_FADE.get(), feed);
    // A copy reads the gains from this frame on; the note's own are aimed anew.
    let mut master = played.master;
    let master = master.each_mut().map(|side| side.block(CUT_FADE));
    for (index, (fade, plane)) in fade.iter_mut().zip(note).enumerate() {
        let plane = &mut plane[..CUT_FADE.get()];
        apply_gain(plane, &master[index % 2]);
        let jumped = fade.jump(Planes::mono(plane), Entry::Full);
        debug_assert!(jumped.is_ok(), "one channel of the fade's length");
    }
}

/// Multiplies each frame of `plane` by the gain that `gain` has on it.
fn apply_gain<F: Float>(plane: &mut [F], gain: &RampBlock<f64>) {
    // The gain moves for the first frames and then stays, so the rest takes one factor, which is
    // faster than asking the ramp for every frame.
    let (moving, steady) = plane.split_at_mut(gain.blended().get().min(plane.len()));
    for (frame, sample) in moving.iter_mut().enumerate() {
        *sample *= F::from_design(gain.value_at(frame));
    }
    let target = F::from_design(gain.target());
    for sample in steady {
        *sample *= target;
    }
}

/// Returns whether a note silenced at once is still fading out.
fn is_fading<F: Float>(fade: &[Splice<F>; PLANES]) -> bool {
    fade.iter().any(Splice::is_fading)
}

impl<F: Float, V: InstrumentVoice, R: PatchReader<V>> Processor<F>
    for InstrumentProcessor<F, V, R>
{
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let Self { patch, core } = self;
        let first = io.output_frame();
        patch.read(first, |patch, context, feed| {
            core.process(io, patch, context, feed);
        });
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
        let level = self.level.value();
        if level != self.glide.target() {
            self.glide.retarget(level);
            // With nothing sounding before this block there is nothing to click.
            if self.table.is_empty() && !is_fading(&self.fade) {
                self.glide.jump_to_target();
            }
        }
        for (range, events) in io.event_input(self.events).segments() {
            if !events.is_empty() {
                let frame = first + range.start as u64;
                for event in events {
                    if let Some(reply) = self.read(*event.value, frame, patch, context, feed) {
                        self.take_reply(reply, Samples::new(range.start), frame);
                    }
                }
                self.retarget();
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
            let glide = self.glide.block(Samples::new(frames));
            let steady = self.level.is_silent(&inputs) && glide.blended() == Samples::ZERO;
            let gain = glide.target();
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
                            self.level.apply_at(&inputs, glide.value_at(frame), frame)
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
        // A glide still on its way keeps the node awake, so that a note that starts before it is
        // over hears the rest of it.
        if silent == [true; OUTPUTS]
            && self.table.is_empty()
            && !is_fading(&self.fade)
            && !self.glide.is_moving()
        {
            // A setting moves only at an event, so it stands at what the last one left.
            for (&output, &value) in self.settings.iter().zip(&self.effect_settings) {
                if value != F::ZERO {
                    io.rest_audio(output, 0, value);
                }
            }
            io.report_idle();
        }
    }
}
