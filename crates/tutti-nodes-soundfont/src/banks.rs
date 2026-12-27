//! [`SoundFontHandle`], what your program keeps of an instrument and gives it banks through, and
//! the audio thread's side of the banks, [`BankReader`].

use core::fmt;
use core::num::NonZeroUsize;
use std::sync::Arc;

use tutti_graph_node::tutti_rt_notify::Notifiers;
use tutti_graph_node::{BackgroundWork, Running, WorkContext};
use tutti_graph_node::{PrepareContext, PrepareError};
use tutti_nodes_control::{PlaceReader, PlaceSource, PlaceTable, Replacer, ReplacerWork};
use tutti_nodes_instrument::{InstrumentControls, InstrumentReadings, PatchReader, VoiceFeed};
use tutti_param::{Controls, Param};
use tutti_rt_seqlock::Generation;
use tutti_soundfont::Bank;
use tutti_units::{Amplitude, Frame};
use tutti_voice_allocation::{Patch, Strike, VoiceSpec};

use crate::feeder::SoundFontFeeder;
use crate::patch::voices;
use crate::stream::{Feed, HandleStream, NodeStream};
use crate::voice::SoundFontVoice;

/// The banks a block of a SoundFont instrument reads.
///
/// They are the one new notes sound and those whose notes still sound. It is the voices'
/// [`Context`](tutti_voice_allocation::NoteVoice::Context).
pub type BankTable = PlaceTable<Bank>;

/// The [`Patch`] of the bank new notes sound.
struct NewNotes<'a>(&'a BankTable);

impl Patch for NewNotes<'_> {
    fn voices(&self, strike: Strike, spec: &mut dyn FnMut(VoiceSpec)) {
        if let Some(bank) = self.0.get(self.0.current()) {
            voices(bank, strike, spec);
        }
    }
}

/// The patch's end of the banks.
#[derive(Clone)]
pub(crate) struct Source {
    places: PlaceSource<Bank>,
    stream: Arc<NodeStream>,
}

impl Source {
    /// The source and the replacer of a patch whose new notes sound `bank`, and that streams by
    /// `stream`.
    pub(crate) fn new(bank: Arc<Bank>, stream: NodeStream) -> (Self, BankReplacer) {
        let (places, replacer) = PlaceSource::new(Arc::clone(&bank));
        let replacer = BankReplacer {
            replacer,
            work: places.work(),
            given: vec![bank],
        };
        let stream = Arc::new(stream);
        (Self { places, stream }, replacer)
    }

    /// The processor's side, for `polyphony` voices.
    pub(crate) fn reader(
        &self,
        cx: &mut PrepareContext<'_>,
        polyphony: NonZeroUsize,
    ) -> Result<BankReader, PrepareError> {
        match self.places.reader(cx, polyphony) {
            Ok(places) => Ok(BankReader {
                places,
                feed: self.stream.feed(cx, polyphony)?,
            }),
            Err(_) => Err(PrepareError::Failed(Box::new(BanksInUse))),
        }
    }
}

/// The error where a second processor is asked of a SoundFont patch whose first one is still alive.
///
/// A [`SoundFontHandle`] hears one processor. Make another instrument for a second render, such as
/// a bounce.
#[derive(Debug, thiserror::Error)]
#[error("the SoundFont patch's banks are in use by a processor that lives")]
pub struct BanksInUse;

/// The controls of a [`SoundFontInstrument`](crate::SoundFontInstrument): its level, its counts,
/// and its bank.
///
/// Keep it when the node goes into the graph.
///
/// New notes sound the bank last [`set`](Self::set), from the start of a block. A note that sounds
/// keeps the bank it started with until it ends, and so does a released or pedaled one. The
/// channels keep their program, controllers, pedals and tuning.
///
/// A channel whose program the new bank lacks falls back as [`preset`](crate::preset) says. Where
/// that gives none it is silent, and keeps its program number for a later bank.
///
/// See [`set`](Self::set) for an example.
///
/// # Call [`collect`](Self::collect)
///
/// Call [`collect`](Self::collect) regularly, where your program calls `Graph::reclaim`.
///
/// The node takes one table of banks at a time. So a bank set before the node has run since the
/// last set **waits**, and only `collect` or another `set` installs it. **A program that does
/// neither leaves it waiting for good**, and the node keeps the bank before.
///
/// `collect` also lets go of the banks no note sounds any more. Without it every such bank stays in
/// memory.
///
/// At most polyphony + 2 banks are kept for the node, and one waiting. A bank let go may stay alive
/// until the next `Graph::reclaim`.
///
/// # A node that does not run
///
/// A node in a graph that is not rendering takes nothing, so only the waiting bank changes. A `set`
/// wakes a sleeping node.
#[derive(Debug, Controls)]
pub struct SoundFontHandle {
    /// The volume of the whole output, as a linear gain: 1 changes nothing.
    ///
    /// It is [`InstrumentControls::level`].
    pub level: Param<Amplitude>,
    /// What the instrument has counted.
    #[controls(skip)]
    pub readings: InstrumentReadings,
    #[controls(skip)]
    places: BankReplacer,
    #[controls(skip)]
    stream: HandleStream,
}

impl SoundFontHandle {
    pub(crate) fn new(
        controls: InstrumentControls,
        places: BankReplacer,
        stream: HandleStream,
    ) -> Self {
        let InstrumentControls { level, readings } = controls;
        Self {
            level,
            readings,
            places,
            stream,
        }
    }

    /// Makes new notes sound `bank`.
    ///
    /// The bank is taken now or, where the node has not taken the last table, at a later
    /// [`collect`](Self::collect). The newest bank wins: one that waits is dropped for it, and the
    /// node never gets it.
    ///
    /// Returns the number to compare [`running`](Self::running) with. It allocates, so call it off
    /// the audio thread.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::sync::Arc;
    /// use tutti_nodes_soundfont::soundfont_instrument;
    /// use tutti_soundfont::BankLoader;
    /// use tutti_voice_allocation::VoiceConfig;
    /// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig, testing::NodeRig};
    /// # use tutti_units::{Frame, Samples};
    /// # /// The bytes of an `.sf2` file with one preset: a square wave, 440 Hz on A4.
    /// # fn square_wave_file() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    /// #     use tutti_soundfont_file::{
    /// #         Bank, Content, InfoText, Instrument, InstrumentZone, Name, Pcm, Preset, PresetZone,
    /// #         Sample, SampleGenerators, SampleMode,
    /// #     };
    /// #     use tutti_ump::midi1::channel_voice::NoteNumber;
    /// #     let mut file = Bank::new(InfoText::new("Squares")?);
    /// #     let points = (0..200).map(|n| if n % 100 < 50 { 8000 } else { -8000 }).collect::<Vec<i16>>();
    /// #     let sample = file.push_sample(Sample {
    /// #         name: Name::new("square")?,
    /// #         content: Content::Pcm(Pcm::new(points)?.looped(50..150)?),
    /// #         sample_rate: 44_000.try_into()?, // 100 points a cycle: 440 Hz
    /// #         original_key: NoteNumber::new(69),
    /// #         correction: 0,
    /// #     })?;
    /// #     let instrument = file.push_instrument(Instrument {
    /// #         name: Name::new("square")?,
    /// #         global: None,
    /// #         zones: vec![InstrumentZone {
    /// #             keys: None,
    /// #             velocities: None,
    /// #             generators: Default::default(),
    /// #             sample_generators: SampleGenerators {
    /// #                 mode: Some(SampleMode::Continuous),
    /// #                 ..Default::default()
    /// #             },
    /// #             modulators: Vec::new(),
    /// #             sample,
    /// #         }],
    /// #     })?;
    /// #     let mut preset = Preset::new(Name::new("Square")?, 0, 0);
    /// #     preset.zones.push(PresetZone {
    /// #         keys: None,
    /// #         velocities: None,
    /// #         generators: Default::default(),
    /// #         modulators: Vec::new(),
    /// #         instrument,
    /// #     });
    /// #     file.push_preset(preset)?;
    /// #     Ok(file.to_vec()?.0)
    /// # }
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    ///
    /// let load = || -> Result<_, Box<dyn std::error::Error>> {
    ///     Ok(Arc::new(BankLoader::new(square_wave_file()?).run()?))
    /// };
    /// let first = load()?;
    /// let (mut node, mut handle) = soundfont_instrument(VoiceConfig::default(), first.clone());
    /// let mut rig = NodeRig::<f32>::prepare(&mut node, RenderConfig::default())?;
    ///
    /// let generation = handle.set(load()?);
    /// assert!(!handle.running().generation.has_reached(generation)); // the node has not run yet
    /// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
    /// rig.run(Samples::new(64), start)?;
    /// assert!(handle.running().generation.has_reached(generation));
    ///
    /// // No note sounds the first bank, so it comes back.
    /// let gone = handle.collect();
    /// assert!(gone.iter().any(|bank| Arc::ptr_eq(bank, &first)));
    /// # Ok(())
    /// # }
    /// ```
    pub fn set(&mut self, bank: Arc<Bank>) -> Generation {
        // The feeder has the bank before a voice can read it.
        self.stream.add(&bank);
        self.places.set(bank)
    }

    /// Returns the number of the last bank the node has taken for its new notes, and the first
    /// frame it did.
    ///
    /// A bank is running once [`running().generation`](Running::generation)
    /// [has reached](Generation::has_reached) what its [`set`](Self::set) returned, from
    /// [`since`](Running::since): the first frame of the first block that ran with it. No bank
    /// is running before a block has, also one the node was prepared with. One that a newer `set`
    /// replaced counts with the newer one. See [`set`](Self::set) for an example.
    #[must_use]
    pub fn running(&self) -> Running {
        self.places.replacer.running()
    }

    /// Installs the waiting bank, and returns the banks no note sounds any more.
    ///
    /// The waiting bank is installed if the node has taken the last table. Every bank dropped since
    /// the last call is returned, those a [`set`](Self::set) dropped among them. One may stay alive
    /// until the next `Graph::reclaim`.
    ///
    /// It allocates and frees, so call it off the audio thread. See [`set`](Self::set) for an
    /// example.
    pub fn collect(&mut self) -> Vec<Arc<Bank>> {
        let gone = self.places.collect();
        self.stream.remove(&gone);
        gone
    }

    /// Returns the feeder of the node's streamed banks on the first call, and `None` after.
    ///
    /// A *streamed* bank is one loaded with
    /// [`BankLoader::streamed`](tutti_soundfont::BankLoader::streamed). The feeder follows what
    /// [`set`](Self::set) sets. With no streamed bank it has nothing to read.
    ///
    /// An offline render needs none: a node prepared
    /// [`Offline`](tutti_graph_node::RenderMode::Offline) reads for itself as it renders.
    ///
    /// See [Streaming from disk](crate#streaming-from-disk) for an example.
    pub fn feeder(&mut self) -> Option<SoundFontFeeder> {
        self.stream.feeder.take()
    }
}

/// The handle's side of the replacing: what gives the node a bank, and the banks it was given that
/// it has not let go.
#[derive(Debug)]
pub(crate) struct BankReplacer {
    replacer: Replacer<Bank>,
    work: ReplacerWork<Bank>,
    given: Vec<Arc<Bank>>,
}

impl BankReplacer {
    fn set(&mut self, bank: Arc<Bank>) -> Generation {
        if !self.given.iter().any(|given| Arc::ptr_eq(given, &bank)) {
            self.given.push(Arc::clone(&bank));
        }
        self.replacer.set(bank)
    }

    /// Runs the replacing work once, and returns the banks the node has let go.
    fn collect(&mut self) -> Vec<Arc<Bank>> {
        // The work tells nobody, needs no frame and does not fail.
        let (notifier, _) = Notifiers::new().0.notifier();
        let mut cx = WorkContext::new(Frame::ZERO, &notifier);
        let _ = self.work.step(&mut cx);
        let kept = self.work.kept();
        let (still, gone) = std::mem::take(&mut self.given)
            .into_iter()
            .partition(|bank| kept.iter().any(|kept| Arc::ptr_eq(kept, bank)));
        self.given = still;
        gone
    }
}

/// The audio thread's side of a SoundFont instrument's banks.
///
/// It reads the table in force once a block and reports which of its banks the voices sound.
pub struct BankReader {
    places: PlaceReader<Bank>,
    feed: Feed,
}

impl fmt::Debug for BankReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BankReader").finish_non_exhaustive()
    }
}

impl PatchReader<SoundFontVoice> for BankReader {
    fn read<R>(
        &mut self,
        first: Frame,
        block: impl FnOnce(&dyn Patch, &BankTable, &mut dyn VoiceFeed<SoundFontVoice>) -> R,
    ) -> R {
        let feed = &mut self.feed;
        self.places
            .read(first, |table| block(&NewNotes(table), table, feed))
    }

    fn report<'a>(&mut self, voices: impl Iterator<Item = &'a SoundFontVoice>) {
        let feed = &mut self.feed;
        feed.begin();
        self.places.report(voices.map(|voice| {
            feed.sounds(voice);
            voice.place()
        }));
        feed.end();
    }

    fn wakes(&mut self) -> bool {
        self.places.written() || self.feed.has_swaps()
    }
}
