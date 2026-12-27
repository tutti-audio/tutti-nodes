//! [`SfzNode`], the instrument, and [`SfzControls`], what your program keeps of it.

use core::fmt;
use core::num::NonZeroUsize;
use std::sync::Arc;

use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_sample::SamplePoint;
use tutti_general_midi::receiver::{InitializedMode, Modes};
use tutti_graph_node::{
    BackgroundWork, Declaration, Node, PrepareContext, PrepareError, Processor, RenderMode, Running,
};
use tutti_midi1::receiver::PedalsAndModes;
use tutti_mpe::Zones;
use tutti_nodes_control::{
    Control, PlaceSource, Ports, ReaderInUse, Replacer, ReplacerWork, SyncedTransport,
    TransportSource,
};
use tutti_nodes_stream::{VoiceFeeder, VoiceReadingHandle, VoiceReadingWork};
use tutti_param::{Controls, Param};
use tutti_rt_lock::Mutex;
use tutti_rt_metrics::{
    Gauge, GaugeWriter, SharedCounter, SharedCounterWriter, gauge, shared_counter,
};
use tutti_rt_seqlock::Generation;
use tutti_sfz::ControllerError;
use tutti_sfz_file::SourceNumber;
use tutti_ump::Group;
use tutti_units::{Amplitude, Losses, Normalized, Samples};
use tutti_universal_sysex::DeviceId;
use tutti_universal_sysex::tuning::KeyTable;

use crate::bus::SENDS;
use crate::load::LoadedSfz;
use crate::pool::pool_size;
use crate::processor::{MAX_LEVEL, Parts, SfzProcessor};
use crate::source::SfzSource;
use crate::stream::{Paging, Reader};
use crate::version::Version;

/// How many stereo outputs an [`SfzNode`] has, from 1 to [`MAX`](Self::MAX); 1 by default.
///
/// An SFZ file can send a region to an output of its own, such as each drum of a kit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Outputs(usize);

impl Outputs {
    /// The most outputs a node has.
    pub const MAX: usize = 16;

    /// Returns `count` outputs, or `None` if a node cannot have that many.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_sfz::Outputs;
    ///
    /// assert_eq!(Outputs::new(2).map(Outputs::get), Some(2));
    /// assert_eq!(Outputs::new(0), None);
    /// assert_eq!(Outputs::new(Outputs::MAX + 1), None);
    /// ```
    #[must_use]
    pub const fn new(count: usize) -> Option<Self> {
        if count >= 1 && count <= Self::MAX {
            Some(Self(count))
        } else {
            None
        }
    }

    /// Returns the number of outputs.
    ///
    /// See [`new`](Self::new) for an example.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }
}

/// A count of outputs is saved as its number.
#[cfg(feature = "serde")]
impl serde::Serialize for Outputs {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.0 as u64)
    }
}

/// Read back through [`Outputs::new`].
#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Outputs {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let count = <usize as serde::Deserialize>::deserialize(deserializer)?;
        Self::new(count).ok_or_else(|| {
            serde::de::Error::custom(format_args!(
                "an SFZ node has 1 to {} outputs, not {count}",
                Self::MAX
            ))
        })
    }
}

impl Default for Outputs {
    fn default() -> Self {
        Self(1)
    }
}

/// The settings an [`SfzNode`] is made with.
///
/// Start from the default and change what you need:
///
/// ```
/// use core::num::NonZeroUsize;
/// use tutti_nodes_sfz::{Outputs, SfzConfig};
///
/// let config = SfzConfig {
///     voices: NonZeroUsize::new(32).unwrap(),
///     outputs: Outputs::new(4).unwrap(),
///     ..SfzConfig::default()
/// };
/// assert_eq!(SfzConfig::default().voices.get(), 64);
/// # let _ = config;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct SfzConfig {
    /// How many voices sound at once, 64 by default. A *voice* is one region sounding one note, so
    /// one note can take several.
    pub voices: NonZeroUsize,
    /// How many stereo outputs the node has, one by default.
    /// [`Bank::outputs`](tutti_sfz::Bank::outputs) is how many the file uses.
    pub outputs: Outputs,
    /// The Group (a set of 16 MIDI channels) whose messages the node reads.
    pub group: Group,
    /// The device ID the node answers to. It reads the Universal System Exclusive messages sent to
    /// this ID or to all devices.
    pub device: DeviceId,
    /// The MPE zones the instrument starts in, and returns to at a reset; none by default. An MPE
    /// Configuration Message changes them. See [MPE](SfzNode#mpe).
    pub zones: Option<Zones>,
    /// The start of the file's random numbers (`lorand`, `amp_random` and the like): the same seed
    /// gives the same ones.
    pub seed: u64,
    /// The tuning the node starts in: a key sounds at the pitch its entry names, and a key whose
    /// entry is "no change" at equal temperament with A4 at 440 Hz. `None`, the default, is equal
    /// temperament for every key. A table is built from pitches by [`KeyTable::from_pitches`].
    /// [Tuning](SfzNode#tuning) says what keeps it and what replaces it.
    pub tuning: Option<KeyTable>,
}

impl SfzConfig {
    /// The modes of an SFZ instrument, whatever its configuration: its own and no General MIDI,
    /// with the pedals and Channel Mode messages kept and applied by the file's rules. The
    /// node's receiver is built with them.
    ///
    /// Give them to what has to know what the instrument behind it does, such as a clip player.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_sfz::{Modes, SfzConfig};
    ///
    /// // A General MIDI System On is ignored.
    /// assert!(matches!(SfzConfig::MODES, Modes::Own(..)));
    /// ```
    pub const MODES: Modes = Modes::Own(InitializedMode::PLAIN, PedalsAndModes::Keep);
}

impl Default for SfzConfig {
    fn default() -> Self {
        Self {
            voices: const { NonZeroUsize::new(64).unwrap() },
            outputs: Outputs(1),
            group: Group::MIN,
            device: DeviceId::DEFAULT,
            zones: None,
            seed: 0,
            tuning: None,
        }
    }
}

/// An SFZ instrument: MIDI notes in, stereo sound out.
///
/// Make one with [`new`](Self::new) from a [`LoadedSfz`], and keep the [`SfzControls`] it gives. What
/// a message starts, releases and turns off follows [`tutti_sfz::Selector`], and each voice is a
/// [`tutti_sfz::Voice`].
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | event input 0 | MIDI messages, as packets |
/// | audio input 0 | the level control input, mono: decibels to add to the level |
/// | audio outputs, first | the notes, stereo: as many as [`SfzConfig::outputs`] |
/// | audio outputs, last four | the sends `fx1` to `fx4`, stereo |
///
/// A region sounds into the output its `output` opcode names. Past the last one the numbers go
/// round (`output=2` of two outputs is the first), as in [`tutti_sfz::Voice`]. A region adds what
/// `effect1` to `effect4` give of it to the sends; a send nothing feeds is silent. What the file
/// asks to be done with the sends and the first output is [`LoadedSfz::effects`].
///
/// # Latency, tail and idle
///
/// The node has no latency: a note starts at the exact frame of its Note On. Its tail (how long a
/// note sounds after its Note Off) is the file's, and has no stated end. The node reports idle when
/// no voice sounds and no fade is to come, and wakes for a new message, level, instrument or
/// controller value.
///
/// # Examples
///
/// Run the node alone, with a Note On at frame 100:
///
/// ```
/// use tutti_events::Timed;
/// use tutti_nodes_sfz::{SfzConfig, SfzNode};
/// use tutti_ump::midi1::channel_voice::{self, NoteNumber};
/// use tutti_ump::midi1::{MidiChannel, U7};
/// use tutti_ump::{Address, Group, Message, Ump};
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_units::{Frame, Samples};
/// # use tutti_sfz::SampleSource;
/// # use tutti_sfz_file::{Limits, NoIncludes, Text};
/// # /// Where the recordings are: here nowhere, since `*sine` is a tone made by the crate.
/// # struct NoFiles;
/// # impl SampleSource for NoFiles {
/// #     type Reader<'a> = std::io::Empty;
/// #     type Error = std::io::Error;
/// #     fn open(&self, _: &Text) -> Result<Self::Reader<'_>, Self::Error> {
/// #         Err(std::io::ErrorKind::NotFound.into())
/// #     }
/// # }
/// # fn load(text: &str) -> Result<std::sync::Arc<tutti_nodes_sfz::LoadedSfz<f32>>, Box<dyn std::error::Error>> {
/// #     let sfz = tutti_sfz_file::parse(text.as_bytes(), &mut NoIncludes, &Limits::default())?;
/// #     Ok(tutti_nodes_sfz::LoadSfz::new(sfz, NoFiles).run()?)
/// # }
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let (mut node, _controls) = SfzNode::new(load("<region> sample=*sine")?, SfzConfig::default());
/// let mut rig = NodeRig::<f32>::prepare(&mut node, RenderConfig::default())?;
/// let [midi] = rig.declaration().event_inputs().indices()?;
/// let [notes, fx1, ..] = rig.declaration().audio_outputs().indices::<5>()?;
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
/// let left = rig.audio_output(notes).plane(0);
/// assert!(left[..100].iter().all(|&x| x == 0.0)); // nothing before the Note On
/// assert!(left[100..].iter().any(|&x| x != 0.0));
/// // The file sends nothing to the first effect.
/// assert!(rig.audio_output(fx1).plane(0).iter().all(|&x| x == 0.0));
/// # Ok(())
/// # }
/// ```
///
/// The [crate page](crate#examples) has one in a graph.
///
/// # Level, Master Volume and Balance
///
/// The level ([`SfzControls::level`] and its control input) is over every output, sends among them,
/// at most [`MAX_LEVEL`]. A new level is read at the next block and reached in a straight line, in
/// linear gain, over [`GAIN_RAMP`](crate::GAIN_RAMP), so it does not click. With no note sounding
/// it is there at once, as it is at the first block. The control input is added to the level on its
/// way, at every frame, with no glide of its own.
///
/// Master Volume, by General MIDI 2's square law, and Master Balance, over the left and right of
/// each output ([`balance_gains`](tutti_general_midi::master::balance_gains)), are over every
/// output too. A change of either reaches what sounds over [`GAIN_RAMP`](crate::GAIN_RAMP); with
/// nothing sounding it is there at once. A System Reset gives both their initial values, whatever
/// device ID set them.
///
/// # Tuning
///
/// The node starts in equal temperament with A4 at 440 Hz, or in the table of
/// [`SfzConfig::tuning`]. The MIDI Tuning Standard's messages change it while it plays.
///
/// The configured table is tuning program 0 of bank 0, and every `prepare` stores it anew. An
/// instrument set later plays it too, and so does a [`fork`](SfzControls::fork).
///
/// - A System Reset puts the table there again and has every channel play it.
/// - A message that stores into program 0 replaces the table like any other.
///
/// A note's pitch is the file's, moved by what the device says: MIDI Tuning (single note and
/// scale/octave tunings, the tuning program and bank), Channel Fine and Coarse Tuning, Master Fine
/// and Coarse Tuning, a MIDI 2.0 Per-Note Pitch Bend, and a note's own pitch (Registered Per-Note
/// Controller #3 or the Pitch 7.9 attribute), which stands for its key and its tuning.
///
/// A retuned key is still a key: how far its pitch is from it goes through the region's
/// `pitch_keytrack`, and the bends and the Channel and Master Tunings are added as they are. The
/// SFZ specification says nothing of a device's tuning; `sfizz` retunes the key before
/// `pitch_keytrack` too.
///
/// A sounding note moves when its tuning changes. A release region that a pedal delays sounds at
/// its note's pitch. The node keeps a note past its voices for as long as fewer than 256 more than
/// its voices have been struck since, and then that region takes its key's tuning. The pitch wheel
/// bends by the region's `bend_up` and `bend_down`.
///
/// # MPE
///
/// With [`SfzConfig::zones`], or after an MPE Configuration Message, the node reads the zones of
/// MPE 1.1 (M1-100) with `tutti-general-midi`'s MPE receiver. SFZ says nothing of MPE. In a zone:
///
/// - A note's pitch is bent by its Member Channel's Pitch Bend and its Manager Channel's, each over
///   the zone's sensitivity, on top of what tuning gives any note of its key. The region's
///   `bend_up` and `bend_down` are for channels in no zone.
/// - Its Channel Pressure (`cc129`) is the larger of the two channels', and its `cc74` is its
///   channel's offset by the manager's from the centre. A region is chosen, and a voice sounds, by
///   these. Until a message sets `cc74`, the file's value stands. After its Note Off a note keeps
///   its Member Channel's part.
/// - Every other message of the Manager Channel is read on each channel of the zone, pedals,
///   controllers, Program Change and Channel Tuning among them. What M1-100 has a receiver ignore
///   on a Member Channel is ignored there. A Member Channel's Reset All Controllers leaves the
///   pedals.
/// - In Mono mode a Member Channel's new note stops the older one.
/// - A channel that enters or leaves a zone has its keys up and its voices cut, and its wheel,
///   pressure and `cc74` reset. One that joins as a member takes what its Manager Channel was told.
///
/// # Events
///
/// Each event acts from its own frame. The node reads all 16 channels of its Group, since
/// `lochan` and `hichan` choose by channel, in MIDI 1.0 or 2.0: Note On and Off, Control Change,
/// Program Change, Pitch Bend, Channel and Polyphonic Pressure. A channel starts with the
/// controllers the file sets (`set_ccN`, and CC 7, 10 and 11 where it sets none) and each
/// Control Change is that controller's value: the node pairs no MSB with an LSB, and no
/// Registered or Assignable Controller is a source of the file's. A Pitch Bend reaches as far as the region's `bend_up`
/// and `bend_down`.
///
/// - A key struck again while down, or releasing, keeps what is each note's own (a per-note
///   pitch, pressure or controller) for four strikes. A fifth puts out the oldest: its voices
///   sound on, at its key's tuning and with none of what was its own, and end as the file says.
/// - All Sound Off cuts the channel's voices with a fade of [`CUT_FADE`](crate::CUT_FADE)
///   frames.
/// - All Notes Off, and the messages that also function as it, are a Note Off for each key that
///   is down on the channel, so a pedal still keeps a note.
/// - Reset All Controllers sets what RP-015 lists.
/// - System Reset cuts every voice with the fade, forgets keys, pedals, switches and counters,
///   and gives the channels the file's controllers again.
/// - Active Sensing: more than 330 ms with no message of the Group then releases every key and
///   lets the pedals up.
///
/// # General MIDI System messages
///
/// General MIDI System On and Off, of either level, ask a device to enter or leave General MIDI.
/// An SFZ instrument has no General MIDI to enter, so the node ignores them: they cut no voice
/// and change no controller, tuning or Master setting. An app that wants a clean instrument when
/// a song starts sends a System Reset (the message `FF`,
/// [`RealTime::Reset`](tutti_ump::midi1::system::RealTime::Reset)) to the node's event input.
///
/// # Voices
///
/// A message starts at most [`SfzConfig::voices`] regions; the rest are counted
/// ([`SfzLosses::unvoiced`]) and are as if the file did not have them, so they turn nothing off
/// and count against no limit.
///
/// The file's `polyphony`, `note_polyphony` and `note_selfmask` choose the voices that give way
/// to a new one, or keep it from starting ([`tutti_sfz::Bank::admit`]). The voices of one
/// message count against each other; one not yet started counts as at full level.
///
/// A voice turned off (by a limit, `off_by` or `stop_loccN`) fades as its region says and no
/// longer counts against the voices; 16 more are made for those. A new voice that finds the
/// node's voices all sounding takes one of an earlier message: a released one before one that
/// is not, then the quietest, then the oldest. That voice is cut with a fade of
/// [`CUT_FADE`](crate::CUT_FADE) frames and counted ([`SfzLosses::stolen`]), as is one of the
/// fading voices cut short when all 16 more are busy.
///
/// # A new file
///
/// [`SfzControls::set`] has the node play another instrument while it plays: new notes take the
/// new one, and those that sound go on with theirs. A node has one processor at a time, so a
/// second `prepare` fails while the first one's lives; [`SfzControls::fork`] is another node for
/// a second render.
///
/// # Time
///
/// Times between messages (`rt_decay`, `lotimer`, `hitimer`, the Active Sensing timeout) are
/// read off the graph's output frames. A committed latency change that moves the node's output
/// frame moves them by as much.
///
/// # The song
///
/// With [`with_transport`](Self::with_transport) the file's tempo opcodes (`lobpm`,
/// `delay_beats`, `sync_beats` and the like) read the transport at the frame of the note.
/// Without one there is no tempo.
pub struct SfzNode<F> {
    source: PlaceSource<Version<F>>,
    config: SfzConfig,
    level: Param<Amplitude>,
    /// Moves when the app sets a controller.
    set: Gauge<u64>,
    transport: Option<TransportSource>,
    /// The number of voices playing; each processor writes it through its own writer.
    sounding: Gauge<u32>,
    counters: SfzCounters,
    /// What the controls and the work share.
    stream: VoiceReadingHandle,
    /// The work of the processor made last, until it is taken.
    work: Option<Box<dyn BackgroundWork>>,
}

/// What an [`SfzNode`] says of itself. What it has lost is [`SfzControls::losses`].
///
/// A clone reads the same figures.
#[derive(Debug, Clone)]
pub struct SfzReadings {
    /// The voices that sounded at the end of the node's last block, those turned off and still
    /// fading among them.
    pub sounding: Gauge<u32>,
}

/// What an [`SfzNode`] has been short of or has left out, since it was made.
///
/// The counts only grow.
///
/// # Examples
///
/// See [`SfzControls::losses`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SfzLosses {
    /// Frames the voices of a streamed instrument played without their recording because a page
    /// was late: those they faded out over, and silence.
    pub missing: Samples,
    /// Regions a message would have started that no voice sounded, counted as `refused`.
    pub unvoiced: Losses,
    /// Voices cut for another when the node had no voice left, a fading one among them, counted as
    /// `evicted`. The node took them on purpose, and they are here all the same: what they would
    /// have sounded is gone for want of [`SfzConfig::voices`].
    pub stolen: Losses,
    /// Released keys that found no place to wait for their pedal and ended at once
    /// ([`tutti_sfz::Selector::overflows`]).
    pub overflows: Losses,
    /// Transport changes published after the node rendered their frame (`lost`), and those at
    /// another sample rate than the graph's, which the node did not follow (`refused`):
    /// [`SyncedTransport`].
    pub transport: Losses,
}

/// The readers of what an [`SfzNode`] has lost.
#[derive(Debug, Clone)]
struct LossReaders {
    missing: SharedCounter<Samples>,
    unvoiced: SharedCounter<Losses>,
    stolen: SharedCounter<Losses>,
    overflows: SharedCounter<Losses>,
    transport: SharedCounter<Losses>,
}

/// What a processor adds to: the writers behind the counts of an [`SfzLosses`].
#[derive(Debug, Clone)]
pub(crate) struct SfzCounters {
    pub(crate) unvoiced: SharedCounterWriter<Losses>,
    pub(crate) stolen: SharedCounterWriter<Losses>,
    pub(crate) overflows: SharedCounterWriter<Losses>,
    pub(crate) transport_losses: SharedCounterWriter<Losses>,
    pub(crate) missing: SharedCounterWriter<Samples>,
}

impl<F> fmt::Debug for SfzNode<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SfzNode")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// The controls of an [`SfzNode`]: its level, its counts, the instrument's own controllers and the
/// instrument it plays.
///
/// Keep them when the node goes into the graph. Clones control the same node, so any thread but the
/// audio thread can have one. See [`set`](Self::set) and
/// [`set_controller`](Self::set_controller) for examples.
#[derive(Controls)]
pub struct SfzControls<F> {
    /// The volume of every output, sends among them, as a linear gain: 1 to start with.
    ///
    /// The node's control input adds to it in decibels.
    pub level: Param<Amplitude>,
    /// What the node has counted.
    #[controls(skip)]
    pub readings: SfzReadings,
    #[controls(skip)]
    loss_readers: LossReaders,
    #[controls(skip)]
    config: SfzConfig,
    #[controls(skip)]
    replacer: Replacer<Version<F>>,
    /// What the controls have set on the node, shared by the clones.
    ///
    /// Only the controls lock it, and the audio thread has no use for it: the processor takes its
    /// instrument from the places it reads, a controller's value from that value's own cell and
    /// the count of sets from a gauge. The node's work has places of its own and never locks this,
    /// so whoever has this lock may take the places' and never the other way round.
    #[controls(skip)]
    state: Arc<Mutex<ControlState<F>>>,
    #[controls(skip)]
    stream: VoiceReadingHandle,
}

/// What an [`SfzControls`] and its clones have set on the node.
struct ControlState<F> {
    /// Says which versions a voice may still sound, for the controllers set on them.
    work: ReplacerWork<Version<F>>,
    /// What new notes sound, set last.
    version: Arc<Version<F>>,
    /// The instrument set last.
    loaded: Arc<LoadedSfz<F>>,
    /// What the app has set of instruments' own controllers, whatever file it set it for.
    controller_values: Vec<(SourceNumber, Normalized)>,
    /// The writer of the node's gauge of `controller_set_count`.
    controller_set_gauge: GaugeWriter<u64>,
    /// How many sets of a controller there have been.
    controller_set_count: u64,
}

impl<F> Clone for SfzControls<F> {
    fn clone(&self) -> Self {
        Self {
            level: self.level.clone(),
            readings: self.readings.clone(),
            loss_readers: self.loss_readers.clone(),
            config: self.config,
            replacer: self.replacer.clone(),
            state: Arc::clone(&self.state),
            stream: self.stream.clone(),
        }
    }
}

impl<F> fmt::Debug for SfzControls<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SfzControls")
            .field("level", &self.level)
            .field("loaded", &self.state.lock().loaded)
            .field("readings", &self.readings)
            .field("losses", &self.loss_readers)
            .finish_non_exhaustive()
    }
}

impl<F: Float> SfzNode<F> {
    /// Creates a node that plays `loaded`, and its controls.
    ///
    /// # Examples
    ///
    /// See [`SfzNode`](SfzNode#examples), which plays a note through one.
    #[must_use]
    pub fn new(loaded: Arc<LoadedSfz<F>>, config: SfzConfig) -> (Self, SfzControls<F>) {
        Self::build(loaded, config, Amplitude::UNITY, Vec::new())
    }

    fn build(
        loaded: Arc<LoadedSfz<F>>,
        config: SfzConfig,
        level: Amplitude,
        set: Vec<(SourceNumber, Normalized)>,
    ) -> (Self, SfzControls<F>) {
        // The processor takes the writer when it is made.
        let (_, sounding) = gauge(0_u32);
        let (unvoiced_writer, unvoiced) = shared_counter();
        let (stolen_writer, stolen) = shared_counter();
        let (overflows_writer, overflows) = shared_counter();
        let (transport_losses_writer, transport_losses) = shared_counter();
        let (missing_writer, missing) = shared_counter();
        let counters = SfzCounters {
            unvoiced: unvoiced_writer,
            stolen: stolen_writer,
            overflows: overflows_writer,
            transport_losses: transport_losses_writer,
            missing: missing_writer,
        };
        let readings = SfzReadings { sounding };
        let loss_readers = LossReaders {
            missing,
            unvoiced,
            stolen,
            overflows,
            transport: transport_losses,
        };
        let level = Param::new(level);
        let version = Version::new(Arc::clone(&loaded), config.seed, &set);
        let (source, replacer) = PlaceSource::new(Arc::clone(&version));
        let (sets, read) = gauge(0_u64);
        let stream = VoiceReadingHandle::default();
        let state = ControlState {
            work: source.work(),
            version,
            loaded,
            controller_values: set,
            controller_set_gauge: sets,
            controller_set_count: 0,
        };
        let controls = SfzControls {
            level: level.clone(),
            readings: readings.clone(),
            loss_readers,
            config,
            replacer,
            state: Arc::new(Mutex::new(state)),
            stream: stream.clone(),
        };
        let node = Self {
            source,
            config,
            level,
            set: read,
            transport: None,
            sounding: readings.sounding,
            counters,
            stream,
            work: None,
        };
        (node, controls)
    }

    /// Returns the node reading the tempo and the song position of `transport`.
    ///
    /// The file's tempo opcodes (`lobpm`, `delay_beats`, `sync_beats` and the like) read the
    /// transport at the frame of the note. Without one there is no tempo.
    ///
    /// # Examples
    ///
    /// A transport a plug-in host drives:
    ///
    /// ```
    /// use tutti_nodes_control::HostTransportWriter;
    /// use tutti_nodes_sfz::{SfzConfig, SfzNode};
    /// use tutti_units::{SampleRate, Samples};
    /// # use tutti_sfz::SampleSource;
    /// # use tutti_sfz_file::{Limits, NoIncludes, Text};
    /// # /// Where the recordings are: here nowhere, since `*sine` is a tone made by the crate.
    /// # struct NoFiles;
    /// # impl SampleSource for NoFiles {
    /// #     type Reader<'a> = std::io::Empty;
    /// #     type Error = std::io::Error;
    /// #     fn open(&self, _: &Text) -> Result<Self::Reader<'_>, Self::Error> {
    /// #         Err(std::io::ErrorKind::NotFound.into())
    /// #     }
    /// # }
    /// # fn load(text: &str) -> Result<std::sync::Arc<tutti_nodes_sfz::LoadedSfz<f32>>, Box<dyn std::error::Error>> {
    /// #     let sfz = tutti_sfz_file::parse(text.as_bytes(), &mut NoIncludes, &Limits::default())?;
    /// #     Ok(tutti_nodes_sfz::LoadSfz::new(sfz, NoFiles).run()?)
    /// # }
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    ///
    /// let host = HostTransportWriter::new(SampleRate::HZ_48000, Samples::new(512));
    /// let (node, _controls) = SfzNode::new(load("<region> sample=*sine")?, SfzConfig::default());
    /// let node = node.with_transport(host.source());
    /// # let _ = node;
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn with_transport(mut self, transport: impl Into<TransportSource>) -> Self {
        self.transport = Some(transport.into());
        self
    }
}

impl<F: Float> SfzControls<F> {
    /// Makes the node play `loaded` from the start of its next block.
    ///
    /// New notes sound the new instrument, and a note that sounds goes on with the one it started
    /// with. The newest one wins. The node takes one at a time, so one set before the node has run
    /// since the last set **waits** until the node's background work, another `set` or an offline
    /// render hands it over; a newer one takes the place of one that waits, which the node then
    /// never gets.
    ///
    /// Returns the number to compare [`running`](Self::running) with. It allocates and locks, so
    /// call it off the audio thread. Of two clones that call it at once, one comes last, and its
    /// instrument is the one new notes sound and [`loaded`](Self::loaded) returns.
    ///
    /// # What the old file still hears
    ///
    /// The file before still hears what ends its notes (note-offs, pedals, controllers), so that
    /// they release as it says, release samples among them. It starts nothing else. It is let go
    /// once its last voice has ended, with whatever it would still have started then.
    ///
    /// The node keeps one file before: where a third is set while the first sounds, the first one's
    /// voices are cut with the fade of [`CUT_FADE`](crate::CUT_FADE) frames.
    ///
    /// The channels keep what messages have told them; a controller no message has set takes the
    /// new file's value. Keys that are down are not the new file's, and its switches, counters and
    /// timers start afresh. What you have set of an instrument's own controllers holds for every
    /// file that has the number.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::sync::Arc;
    /// use tutti_graph_node::tutti_rt_notify::Notifiers;
    /// use tutti_graph_node::{BackgroundWork, Node, WorkContext};
    /// use tutti_nodes_sfz::{SfzConfig, SfzNode};
    /// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
    /// # use tutti_units::{Frame, Samples};
    /// # use tutti_sfz::SampleSource;
    /// # use tutti_sfz_file::{Limits, NoIncludes, Text};
    /// # /// Where the recordings are: here nowhere, since `*sine` is a tone made by the crate.
    /// # struct NoFiles;
    /// # impl SampleSource for NoFiles {
    /// #     type Reader<'a> = std::io::Empty;
    /// #     type Error = std::io::Error;
    /// #     fn open(&self, _: &Text) -> Result<Self::Reader<'_>, Self::Error> {
    /// #         Err(std::io::ErrorKind::NotFound.into())
    /// #     }
    /// # }
    /// # fn load(text: &str) -> Result<std::sync::Arc<tutti_nodes_sfz::LoadedSfz<f32>>, Box<dyn std::error::Error>> {
    /// #     let sfz = tutti_sfz_file::parse(text.as_bytes(), &mut NoIncludes, &Limits::default())?;
    /// #     Ok(tutti_nodes_sfz::LoadSfz::new(sfz, NoFiles).run()?)
    /// # }
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    ///
    /// let first = load("<region> sample=*sine")?;
    /// let (mut node, controls) = SfzNode::new(first.clone(), SfzConfig::default());
    /// let mut rig = NodeRig::<f32>::prepare(&mut node, RenderConfig::default())?;
    /// // A graph runs the node's work on your threads. Here it is stepped by hand.
    /// let mut work = node.take_work().ok_or("a node rendered live has work")?;
    /// # let (notifiers, _tick) = Notifiers::new();
    /// # let (notifier, _listener) = notifiers.notifier();
    /// # let mut cx = WorkContext::new(Frame::ZERO, &notifier);
    ///
    /// let generation = controls.set(load("<region> sample=*saw")?);
    /// assert!(!controls.running().generation.has_reached(generation)); // the node has not run yet
    /// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
    /// rig.run(Samples::new(64), start)?;
    /// assert!(controls.running().generation.has_reached(generation));
    ///
    /// // No note sounds the first instrument, so the work lets it go.
    /// work.step(&mut cx)?;
    /// rig.run(Samples::new(64), start)?;
    /// work.step(&mut cx)?;
    /// assert_eq!(Arc::strong_count(&first), 1);
    /// # Ok(())
    /// # }
    /// ```
    pub fn set(&self, loaded: Arc<LoadedSfz<F>>) -> Generation {
        // One lock over the whole of it, so that the node and `loaded` agree on the last.
        let mut state = self.state.lock();
        let version = Version::new(
            Arc::clone(&loaded),
            self.config.seed,
            &state.controller_values,
        );
        state.loaded = loaded;
        state.version = Arc::clone(&version);
        self.replacer.set(version)
    }

    /// Returns the number of the last instrument the node has taken for its new notes, and the first
    /// frame it did.
    ///
    /// An instrument is running once [`running().generation`](Running::generation)
    /// [has reached](Generation::has_reached) what its [`set`](Self::set) returned, from
    /// [`since`](Running::since): the first frame of the first block that ran with it. No instrument
    /// is running before a block has, also one the node was prepared with. One that a newer `set`
    /// replaced counts with the newer one. See [`set`](Self::set) for an example.
    #[must_use]
    pub fn running(&self) -> Running {
        self.replacer.running()
    }

    /// Has the node's work open again the recordings that failed to read.
    ///
    /// The graph reports each failure once, as a [`WorkError`](tutti_graph_node::WorkError) with
    /// the recording's path, and the work opens it no more until this is called. A recording
    /// whose source panicked stays failed. An offline render reads for itself and takes no retry.
    pub fn retry(&self) {
        self.stream.retry();
    }

    /// Returns the bytes of the page buffers the node's work has alive for streamed recordings,
    /// as of its last step.
    ///
    /// This is beside what the banks keep in memory
    /// ([`Bank::resident_bytes`](tutti_sfz::Bank::resident_bytes)).
    #[must_use]
    pub fn page_bytes(&self) -> usize {
        self.stream.page_bytes()
    }

    /// Returns another node with what these controls have set now, for a render of its own.
    ///
    /// Use it for a *bounce* (a render to a file) while this node plays. A node has one processor
    /// at a time, so a second `prepare` of the same node fails while the first one's lives.
    ///
    /// It copies the instrument set last, the config, the level and the instrument's own
    /// controllers. It has heard no message, and a later call on either set of controls does not reach the
    /// other. Give it the transport with [`with_transport`](SfzNode::with_transport); it has
    /// background work of its own.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_sfz::{SfzConfig, SfzNode};
    /// use tutti_units::Amplitude;
    /// # use tutti_sfz::SampleSource;
    /// # use tutti_sfz_file::{Limits, NoIncludes, Text};
    /// # /// Where the recordings are: here nowhere, since `*sine` is a tone made by the crate.
    /// # struct NoFiles;
    /// # impl SampleSource for NoFiles {
    /// #     type Reader<'a> = std::io::Empty;
    /// #     type Error = std::io::Error;
    /// #     fn open(&self, _: &Text) -> Result<Self::Reader<'_>, Self::Error> {
    /// #         Err(std::io::ErrorKind::NotFound.into())
    /// #     }
    /// # }
    /// # fn load(text: &str) -> Result<std::sync::Arc<tutti_nodes_sfz::LoadedSfz<f32>>, Box<dyn std::error::Error>> {
    /// #     let sfz = tutti_sfz_file::parse(text.as_bytes(), &mut NoIncludes, &Limits::default())?;
    /// #     Ok(tutti_nodes_sfz::LoadSfz::new(sfz, NoFiles).run()?)
    /// # }
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    ///
    /// let (_node, controls) = SfzNode::new(load("<region> sample=*sine")?, SfzConfig::default());
    /// controls.level.store(Amplitude::clamped(0.5));
    /// let (_bounce, other) = controls.fork();
    /// assert_eq!(other.level.load(), Amplitude::clamped(0.5));
    ///
    /// controls.level.store(Amplitude::UNITY);
    /// assert_eq!(other.level.load(), Amplitude::clamped(0.5)); // its own
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn fork(&self) -> (SfzNode<F>, Self) {
        let (loaded, values) = {
            let state = self.state.lock();
            (Arc::clone(&state.loaded), state.controller_values.clone())
        };
        SfzNode::build(loaded, self.config, self.level.load(), values)
    }

    /// Sets one of the instrument's own controllers.
    ///
    /// These are controllers above 137 that the file names
    /// ([`Bank::instrument_controllers`](tutti_sfz::Bank::instrument_controllers)); no MIDI message
    /// carries them. A host that automates such a controller by MIDI is not covered.
    ///
    /// The node takes the value at the start of its next block, before the block's events, as a
    /// controller's message. So it can start `on_loccN` regions and stop `stop_loccN` ones (those
    /// of a file before are only stopped). Of several sets within a block the last is taken. A
    /// value set before the node is in a graph starts nothing. It stays set over a reset.
    ///
    /// # Errors
    ///
    /// Returns [`ControllerError::Unknown`] where the instrument set last has no such controller of
    /// its own.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_sfz::{ControllerError, SfzConfig, SfzNode};
    /// use tutti_sfz_file::SourceNumber;
    /// use tutti_units::Normalized;
    /// # use tutti_sfz::SampleSource;
    /// # use tutti_sfz_file::{Limits, NoIncludes, Text};
    /// # /// Where the recordings are: here nowhere, since `*sine` is a tone made by the crate.
    /// # struct NoFiles;
    /// # impl SampleSource for NoFiles {
    /// #     type Reader<'a> = std::io::Empty;
    /// #     type Error = std::io::Error;
    /// #     fn open(&self, _: &Text) -> Result<Self::Reader<'_>, Self::Error> {
    /// #         Err(std::io::ErrorKind::NotFound.into())
    /// #     }
    /// # }
    /// # fn load(text: &str) -> Result<std::sync::Arc<tutti_nodes_sfz::LoadedSfz<f32>>, Box<dyn std::error::Error>> {
    /// #     let sfz = tutti_sfz_file::parse(text.as_bytes(), &mut NoIncludes, &Limits::default())?;
    /// #     Ok(tutti_nodes_sfz::LoadSfz::new(sfz, NoFiles).run()?)
    /// # }
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    ///
    /// // Controller 200 is the file's own: it turns the volume up to 6 dB.
    /// let text = "<region> sample=*sine volume_oncc200=6";
    /// let (_node, controls) = SfzNode::new(load(text)?, SfzConfig::default());
    /// let (own, midi) = (SourceNumber::new(200), SourceNumber::new(7));
    /// let half = Normalized::new(0.5).unwrap();
    ///
    /// controls.set_controller(own, half)?;
    /// assert_eq!(controls.controller(own), Ok(half));
    /// // CC 7 is MIDI's, not the file's own.
    /// assert_eq!(controls.set_controller(midi, half), Err(ControllerError::Unknown(midi)));
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_controller(
        &self,
        number: SourceNumber,
        value: Normalized,
    ) -> Result<(), ControllerError> {
        let mut state = self.state.lock();
        if state.version.cell(number).is_none() {
            return Err(ControllerError::Unknown(number));
        }
        // Every instrument a voice may still sound, and the one that waits.
        for version in state.work.values_in_use() {
            if let Some(cell) = version.cell(number) {
                cell.store(value);
            }
        }
        match state
            .controller_values
            .iter_mut()
            .find(|(set, _)| *set == number)
        {
            Some((_, set)) => *set = value,
            None => state.controller_values.push((number, value)),
        }
        state.controller_set_count += 1;
        let count = state.controller_set_count;
        state.controller_set_gauge.set(count);
        Ok(())
    }

    /// Returns the value of one of the instrument's own controllers: what was last set, else what
    /// the file sets.
    ///
    /// See [`set_controller`](Self::set_controller) for an example.
    ///
    /// # Errors
    ///
    /// As [`set_controller`](Self::set_controller).
    pub fn controller(&self, number: SourceNumber) -> Result<Normalized, ControllerError> {
        let state = self.state.lock();
        let cell = state.version.cell(number);
        Ok(cell.ok_or(ControllerError::Unknown(number))?.load())
    }

    /// Returns what the node has been short of or has left out, since it was made.
    ///
    /// Read it from any thread. A [`fork`](Self::fork) counts from zero on its own.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_sfz::{SfzConfig, SfzLosses, SfzNode};
    /// # use tutti_sfz::SampleSource;
    /// # use tutti_sfz_file::{Limits, NoIncludes, Text};
    /// # /// Where the recordings are: here nowhere, since `*sine` is a tone made by the crate.
    /// # struct NoFiles;
    /// # impl SampleSource for NoFiles {
    /// #     type Reader<'a> = std::io::Empty;
    /// #     type Error = std::io::Error;
    /// #     fn open(&self, _: &Text) -> Result<Self::Reader<'_>, Self::Error> {
    /// #         Err(std::io::ErrorKind::NotFound.into())
    /// #     }
    /// # }
    /// # fn load(text: &str) -> Result<std::sync::Arc<tutti_nodes_sfz::LoadedSfz<f32>>, Box<dyn std::error::Error>> {
    /// #     let sfz = tutti_sfz_file::parse(text.as_bytes(), &mut NoIncludes, &Limits::default())?;
    /// #     Ok(tutti_nodes_sfz::LoadSfz::new(sfz, NoFiles).run()?)
    /// # }
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    ///
    /// let (_node, controls) = SfzNode::new(load("<region> sample=*sine")?, SfzConfig::default());
    /// // Nothing has played, so nothing is lost.
    /// assert_eq!(controls.losses(), SfzLosses::default());
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn losses(&self) -> SfzLosses {
        SfzLosses {
            missing: self.loss_readers.missing.get(),
            unvoiced: self.loss_readers.unvoiced.get(),
            stolen: self.loss_readers.stolen.get(),
            overflows: self.loss_readers.overflows.get(),
            transport: self.loss_readers.transport.get(),
        }
    }

    /// Returns the instrument set last, applied or not.
    pub fn loaded(&self) -> Arc<LoadedSfz<F>> {
        Arc::clone(&self.state.lock().loaded)
    }
}

impl<F: Float + SamplePoint<F>> Node<F> for SfzNode<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = cx.config().sample_rate();
        let block = cx.config().max_block().get();
        let mut ports = Ports::new();
        let events = ports.event_input();
        let level = Control::declare(
            &mut ports,
            self.level.clone(),
            Offset::Decibels,
            Amplitude::MIN..=Amplitude::clamped(MAX_LEVEL),
        );
        let outputs = (0..self.config.outputs.get() + SENDS)
            .map(|_| ports.audio_output(ChannelMap::STEREO))
            .collect();
        let transport = self
            .transport
            .as_ref()
            .map(|transport| {
                SyncedTransport::new(transport, self.counters.transport_losses.clone(), cx)
                    .map_err(|e| PrepareError::Failed(Box::new(e)))
            })
            .transpose()?;
        // A place for each voice the pool has.
        let voices = pool_size(self.config.voices);
        let places = self
            .source
            .reader(cx, voices)
            .map_err(|e| PrepareError::Failed(Box::new(e)))?;
        // An offline render reads for itself, and may block and allocate to.
        let offline = cx.config().mode() == RenderMode::Offline;
        // The feeder takes the instruments from the replacer itself.
        let (feeder, pages) = VoiceFeeder::new(SfzSource::new(self.source.work()), voices.get());
        let (reader, work) = if offline {
            (Reader::Offline(Box::new(feeder)), None)
        } else {
            let replacer = self.source.work();
            let work = VoiceReadingWork::new(replacer, feeder, &self.stream, cx.notifier().clone());
            let work: Box<dyn BackgroundWork> = Box::new(work);
            (Reader::BackgroundWork(cx.notifier().clone()), Some(work))
        };
        let paging = Paging::new(pages, reader);
        let processor = SfzProcessor::new(Parts {
            places,
            config: self.config,
            rate,
            block,
            events,
            level,
            outputs,
            set: self.set.clone(),
            transport,
            sounding: self.sounding.reopen(),
            counters: self.counters.clone(),
            paging,
        })
        .ok_or_else(|| PrepareError::Failed(Box::new(ReaderInUse)))?;
        // Only once nothing can fail: a refused node has no processor for a work to read for.
        self.work = work;
        Ok(ports.finish(processor))
    }

    fn take_work(&mut self) -> Option<Box<dyn BackgroundWork>> {
        self.work.take()
    }
}
