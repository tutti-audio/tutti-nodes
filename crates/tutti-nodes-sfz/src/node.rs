//! [`SfzNode`], the instrument, and [`SfzHandle`], what the app keeps of it.

use core::fmt;
use core::num::NonZeroUsize;
use std::sync::Arc;

use tutti_buffers::{ChannelMap, Float};
use tutti_dsp_interpolation::Offset;
use tutti_dsp_sample::SamplePoint;
use tutti_graph_node::{Declaration, Node, PrepareContext, PrepareError, Processor, RenderMode};
use tutti_mpe::Zones;
use tutti_nodes_control::{
    Control, PlaceSource, Ports, ReaderInUse, Replacer, SyncedTransport, TransportSource,
};
use tutti_param::{Controls, Param};
use tutti_rt_metrics::{Gauge, GaugeWriter, SharedCounter, gauge};
use tutti_rt_seqlock::Generation;
use tutti_sfz::ControllerError;
use tutti_sfz_file::SourceNumber;
use tutti_ump::Group;
use tutti_units::{Amplitude, Losses, Normalized};
use tutti_universal_sysex::DeviceId;
use tutti_universal_sysex::tuning::KeyTable;

use crate::bus::SENDS;
#[cfg(streams)]
use crate::feeder::SfzFeeder;
use crate::load::LoadedSfz;
use crate::pool::pool_size;
use crate::processor::{MAX_LEVEL, Parts, SfzProcessor};
use crate::stream::{HandleStream, NodeStream, sides};
use crate::version::Version;

/// How many stereo outputs an [`SfzNode`] has, 1 to [`MAX`](Self::MAX), 1 by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Outputs(usize);

impl Outputs {
    /// The most a node has.
    pub const MAX: usize = 16;

    /// `count` outputs, if a node can have that many.
    #[must_use]
    pub const fn new(count: usize) -> Option<Self> {
        if count >= 1 && count <= Self::MAX {
            Some(Self(count))
        } else {
            None
        }
    }

    /// How many.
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

/// What an [`SfzNode`] is built with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct SfzConfig {
    /// How many voices sound at once, 64 unless said otherwise. A voice is one region sounding
    /// one note, so one note can take several.
    pub voices: NonZeroUsize,
    /// How many stereo outputs the node has, one unless said otherwise.
    /// [`Bank::outputs`](tutti_sfz::Bank::outputs) is how many the file uses.
    pub outputs: Outputs,
    /// The Group whose messages the node reads.
    pub group: Group,
    /// The Device ID the node answers to: it reads the Universal System Exclusive messages sent
    /// to this ID or to all devices, of which General MIDI System On and Off reset it.
    pub device: DeviceId,
    /// The MPE zones the instrument starts in, and returns to at a reset; none unless said
    /// otherwise. An MPE Configuration Message changes them.
    pub zones: Option<Zones>,
    /// What the random numbers of the file (`lorand`, `amp_random` and the like) follow from.
    pub seed: u64,
    /// The tuning the node starts in: a key sounds at the pitch its word names, and a key whose
    /// word is "no change" at equal temperament with A4 at 440 Hz; none, and every key in equal
    /// temperament, unless said otherwise. [Tuning](SfzNode#tuning) says what keeps it and what
    /// replaces it. A table is built from pitches by [`KeyTable::from_pitches`].
    pub tuning: Option<KeyTable>,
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

/// An SFZ instrument: notes in, stereo out.
///
/// What a message starts, releases and turns off is [`tutti_sfz::Selector`]'s, and each voice is
/// a [`tutti_sfz::Voice`]; their readings of the format are theirs.
///
/// # Ports
///
/// 1. event input: the MIDI packets;
/// 2. audio input 0: the level control input, mono, an offset in decibels;
/// 3. audio outputs, stereo: [`SfzConfig::outputs`] of them, then four sends, `fx1` to `fx4`.
///
/// A region sounds into the output its `output` opcode names, and past the last one the numbers
/// go round (`output=2` of two outputs is the first), as [`tutti_sfz::Voice`] does. It adds
/// what `effect1` to `effect4` give of it to the sends; a send nothing feeds is silent. What
/// the file asks to be done with the sends and the first output is
/// [`LoadedSfz::effects`]'s.
///
/// # Level, Master Volume and Balance
///
/// The level ([`SfzHandle::level`] and its control input) is over every output, sends among
/// them, at most [`MAX_LEVEL`]. So are Master Volume, by General MIDI 2's
/// square law, and Master Balance, over the left and right of each
/// ([`balance_gains`](tutti_general_midi::master::balance_gains)). A change of either reaches
/// what sounds in [`GAIN_RAMP`](crate::GAIN_RAMP); with nothing sounding it is there at once.
/// General MIDI System On and Off and System Reset give both their initial values.
///
/// # Tuning
///
/// The node starts in equal temperament with A4 at 440 Hz, or in the table of
/// [`SfzConfig::tuning`], and the MIDI Tuning Standard's messages change it while it plays. The
/// configured table is tuning program 0 of bank 0, and every `prepare` stores it anew. An
/// instrument set later plays it too, and so does a [`fork`](SfzHandle::fork). A System Reset puts it there again and has every channel play it. A General MIDI System
/// On or Off puts every channel in equal temperament, as General MIDI 2 asks of its initial
/// status, and keeps the programs: a channel plays the table again once it selects it (RPN
/// 00/03, value 0), or once a message stores into program 0. A message that stores into program
/// 0 replaces the table like any other.
///
/// # Events
///
/// Each event acts from its own frame. The node reads all 16 channels of its Group, since
/// `lochan` and `hichan` choose by channel, in MIDI 1.0 or 2.0: Note On and Off, Control Change,
/// Program Change, Pitch Bend, Channel and Polyphonic Pressure. A channel starts with the
/// controllers the file sets (`set_ccN`, and CC 7, 10 and 11 where it sets none) and each
/// Control Change is that controller's value: the node pairs no MSB with an LSB, and reads no
/// Registered or Assignable Controller. A Pitch Bend reaches as far as the region's `bend_up`
/// and `bend_down`.
///
/// - All Sound Off cuts the channel's voices with a fade of [`CUT_FADE`](crate::CUT_FADE)
///   frames.
/// - All Notes Off, and the messages that also function as it, are a Note Off for each key that
///   is down on the channel, so a pedal still keeps a note.
/// - Reset All Controllers sets what RP-015 lists.
/// - System Reset and General MIDI System On and Off cut every voice with the fade, forget
///   keys, pedals, switches and counters, and give the channels the file's controllers again.
/// - Active Sensing: more than 330 ms with no message of the Group then releases every key and
///   lets the pedals up.
///
/// # Voices
///
/// A message starts at most [`SfzConfig::voices`] regions; the rest are counted
/// ([`SfzReadings::unvoiced`]) and are as if the file did not have them, so they turn nothing off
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
/// [`CUT_FADE`](crate::CUT_FADE) frames and counted ([`SfzReadings::stolen`]), as is one of the
/// fading voices cut short when all 16 more are busy.
///
/// # A new file
///
/// [`SfzHandle::set`] has the node play another instrument while it plays: new notes take the
/// new one, and those that sound go on with theirs. A node has one processor at a time, so a
/// second `prepare` fails while the first one's lives; [`SfzHandle::fork`] is another node for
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
///
/// # Idle
///
/// The latency is none and the tail has no stated end. The node reports idle when no voice
/// sounds and no fade is to come.
pub struct SfzNode<F> {
    source: PlaceSource<Version<F>>,
    config: SfzConfig,
    level: Param<Amplitude>,
    /// Moves when the app sets a controller.
    set: Gauge<u64>,
    transport: Option<TransportSource>,
    readings: SfzReadings,
    stream: NodeStream,
}

/// The counts of an [`SfzNode`]. Each counts from when the node was made, and a clone reads the
/// same count.
#[derive(Debug, Clone)]
pub struct SfzReadings {
    /// The voices that sounded at the end of the node's last block, those turned off and still
    /// fading among them.
    pub sounding: Gauge<u32>,
    /// The regions a message would have started and no voice sounded (`refused`).
    pub unvoiced: SharedCounter<Losses>,
    /// The voices cut for another when the node had no voice left (`evicted`).
    pub stolen: SharedCounter<Losses>,
    /// The released keys that found no place to wait for their pedal and ended at once
    /// ([`tutti_sfz::Selector::overflows`]).
    pub overflows: SharedCounter<Losses>,
    /// The transport changes published after the node rendered their frame (`lost`), and the
    /// publications at another rate than the graph's, which the node did not follow
    /// (`refused`): [`SyncedTransport`].
    pub transport_losses: SharedCounter<Losses>,
    /// The output frames a voice of a streamed instrument gave without its sample, because a
    /// page was not there in time: those it faded out over, and silence (`lost`).
    pub missing: SharedCounter<Losses>,
}

impl<F> fmt::Debug for SfzNode<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SfzNode")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// What the app keeps of an [`SfzNode`]: what it plays and what it has done.
#[derive(Controls)]
pub struct SfzHandle<F> {
    /// The gain of every output, sends among them, 1 to start with. The control input moves it
    /// in decibels.
    pub level: Param<Amplitude>,
    /// The counts.
    #[controls(skip)]
    pub readings: SfzReadings,
    #[controls(skip)]
    config: SfzConfig,
    #[controls(skip)]
    replacer: Replacer<Version<F>>,
    /// The versions not yet given back, the one set last at the end.
    #[controls(skip)]
    versions: Vec<Arc<Version<F>>>,
    /// The instrument set last.
    #[controls(skip)]
    loaded: Arc<LoadedSfz<F>>,
    /// What the app has set of instruments' own controllers, whatever file it set it for.
    #[controls(skip)]
    set: Vec<(SourceNumber, Normalized)>,
    #[controls(skip)]
    sets: GaugeWriter<u64>,
    /// How many sets there have been.
    #[controls(skip)]
    count: u64,
    #[controls(skip)]
    stream: HandleStream,
}

impl<F> fmt::Debug for SfzHandle<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SfzHandle")
            .field("level", &self.level)
            .field("loaded", &self.loaded)
            .field("readings", &self.readings)
            .finish_non_exhaustive()
    }
}

impl<F: Float> SfzNode<F> {
    /// A node that plays `loaded`, and its handle.
    #[must_use]
    pub fn new(loaded: Arc<LoadedSfz<F>>, config: SfzConfig) -> (Self, SfzHandle<F>) {
        Self::build(loaded, config, Amplitude::UNITY, Vec::new())
    }

    fn build(
        loaded: Arc<LoadedSfz<F>>,
        config: SfzConfig,
        level: Amplitude,
        set: Vec<(SourceNumber, Normalized)>,
    ) -> (Self, SfzHandle<F>) {
        // The processor takes the writer when it is made.
        let (_, sounding) = gauge(0_u32);
        let readings = SfzReadings {
            sounding,
            unvoiced: SharedCounter::new(),
            stolen: SharedCounter::new(),
            overflows: SharedCounter::new(),
            transport_losses: SharedCounter::new(),
            missing: SharedCounter::new(),
        };
        let level = Param::new(level);
        let version = Version::new(Arc::clone(&loaded), config.seed, &set);
        let (source, replacer) = PlaceSource::new(Arc::clone(&version));
        let (sets, read) = gauge(0_u64);
        let (node_stream, handle_stream) = sides(&loaded, pool_size(config.voices).get());
        let handle = SfzHandle {
            level: level.clone(),
            config,
            replacer,
            versions: vec![version],
            loaded,
            set,
            sets,
            count: 0,
            readings: readings.clone(),
            stream: handle_stream,
        };
        let node = Self {
            source,
            config,
            level,
            set: read,
            transport: None,
            readings,
            stream: node_stream,
        };
        (node, handle)
    }

    /// The node reading the tempo and the song position of `transport`.
    #[must_use]
    pub fn with_transport(mut self, transport: impl Into<TransportSource>) -> Self {
        self.transport = Some(transport.into());
        self
    }
}

impl<F: Float> SfzHandle<F> {
    /// Has the node play `loaded`, from the start of its next block: new notes sound the new
    /// instrument, and a note that sounds goes on with the one it started with.
    ///
    /// The file before still hears what ends its notes (note-offs, pedals, controllers), so
    /// that they release as it says, release samples among them, and starts nothing else. It
    /// is let go once its last voice has ended, with whatever it would still have started then.
    /// The node keeps one file before: where a third is set while it sounds, its voices are
    /// cut with the fade of [`CUT_FADE`](crate::CUT_FADE) frames.
    ///
    /// The channels keep what messages have told them; a controller no message has set takes
    /// the new file's value. Keys that are down are not the new file's, and its switches,
    /// counters and timers start afresh. What the app has set of an instrument's own
    /// controllers holds for every file that has the number.
    ///
    /// The newest file wins. The node takes one at a time, so one set before it has run since the
    /// last set **waits**, and only [`collect`](Self::collect) or another set hands it over; a
    /// newer one takes the place of one that waits, which the node then never gets. Answers the
    /// generation to compare [`applied`](Self::applied) with. It allocates; call it off the audio
    /// thread.
    pub fn set(&mut self, loaded: Arc<LoadedSfz<F>>) -> Generation {
        let version = Version::new(Arc::clone(&loaded), self.config.seed, &self.set);
        // The feeder has the instrument before a voice can read it.
        self.stream.add(&loaded);
        self.loaded = loaded;
        self.versions.push(Arc::clone(&version));
        self.replacer.set(version)
    }

    /// The generation of the last instrument the node's new notes sound: one is applied once this
    /// [has reached](Generation::has_reached) what its [`set`](Self::set) answered. One that a newer
    /// set replaced counts as applied with the newer one.
    #[must_use]
    pub fn applied(&self) -> Generation {
        self.replacer.applied()
    }

    /// Hands a waiting instrument to the node, if it has run since the last set, and gives back
    /// each instrument it is done with, for which no voice of the node sounds, or which a newer one
    /// replaced while it waited. One may stay alive
    /// until the next `Graph::reclaim`. Call it regularly, where the app calls
    /// `Graph::reclaim`: without it a waiting instrument is never played and one done with stays
    /// in memory. It allocates and frees; call it off the audio thread.
    pub fn collect(&mut self) -> Vec<Arc<LoadedSfz<F>>> {
        let gone = self.replacer.collect();
        self.versions
            .retain(|version| !gone.iter().any(|g| Arc::ptr_eq(g, version)));
        if !gone.is_empty() {
            self.stream
                .keep(self.versions.iter().map(|version| &version.loaded));
        }
        gone.iter()
            .map(|version| Arc::clone(&version.loaded))
            .collect()
    }

    /// The feeder of the streamed instruments the node plays, those loaded with
    /// [`LoadSfz::streamed`](crate::LoadSfz::streamed): the first call's, and `None` after. It
    /// follows what [`set`](Self::set) sets. With no streamed instrument it has nothing to
    /// read.
    ///
    /// An offline render needs none: a node prepared
    /// [`Offline`](tutti_graph_node::RenderMode::Offline) reads for itself as it renders.
    #[cfg(streams)]
    pub fn feeder(&mut self) -> Option<SfzFeeder> {
        self.stream.feeder.take()
    }

    /// Another node with what this handle has set now, for a render of its own, such as a
    /// bounce while this one plays: the instrument set last, the config, the level and the
    /// instrument's own controllers. It has heard no message. A later call on either handle
    /// does not reach the other. The transport is given to it by
    /// [`with_transport`](SfzNode::with_transport), and its handle has a
    /// feeder of its own to give.
    #[must_use]
    pub fn fork(&self) -> (SfzNode<F>, Self) {
        SfzNode::build(
            Arc::clone(&self.loaded),
            self.config,
            self.level.load(),
            self.set.clone(),
        )
    }

    /// Sets one of the instrument's own controllers: one above 137 that the file names
    /// ([`Bank::instrument_controllers`](tutti_sfz::Bank::instrument_controllers)), which no
    /// MIDI message carries. The node takes it at the start of its next block, before the
    /// block's events, as a controller's message: it can start `on_loccN` regions and stop
    /// `stop_loccN` ones (those of a file before are only stopped). Of several sets within a
    /// block the last is taken. A value set before the node is in a graph starts nothing. It
    /// stays set over a reset.
    ///
    /// A host that automates such a controller by MIDI is not covered: no message reaches it.
    ///
    /// # Errors
    ///
    /// [`ControllerError::Unknown`] where the instrument set last has no such controller of
    /// its own.
    pub fn set_controller(
        &mut self,
        number: SourceNumber,
        value: Normalized,
    ) -> Result<(), ControllerError> {
        self.cell(number)?;
        for version in &self.versions {
            if let Some(cell) = version.cell(number) {
                cell.store(value);
            }
        }
        match self.set.iter_mut().find(|(set, _)| *set == number) {
            Some((_, set)) => *set = value,
            None => self.set.push((number, value)),
        }
        self.count += 1;
        self.sets.set(self.count);
        Ok(())
    }

    /// The value of one of the instrument's own controllers: what was last set, else what the
    /// file sets.
    ///
    /// # Errors
    ///
    /// As [`set_controller`](Self::set_controller).
    pub fn controller(&self, number: SourceNumber) -> Result<Normalized, ControllerError> {
        Ok(self.cell(number)?.load())
    }

    /// The cell of `number` in the instrument set last.
    fn cell(&self, number: SourceNumber) -> Result<&Param<Normalized>, ControllerError> {
        self.versions
            .last()
            .and_then(|version| version.cell(number))
            .ok_or(ControllerError::Unknown(number))
    }

    /// The instrument set last, applied or not.
    pub fn loaded(&self) -> &Arc<LoadedSfz<F>> {
        &self.loaded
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
                SyncedTransport::new(transport, self.readings.transport_losses.clone(), cx)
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
        let paging = self.stream.paging(offline, voices.get())?;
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
            sounding: self.readings.sounding.reopen(),
            readings: self.readings.clone(),
            paging,
        })
        .ok_or_else(|| PrepareError::Failed(Box::new(ReaderInUse)))?;
        Ok(ports.finish(processor))
    }
}
