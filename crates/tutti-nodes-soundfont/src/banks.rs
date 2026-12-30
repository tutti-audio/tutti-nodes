//! [`SoundFontControls`], what your program keeps of an instrument and gives it banks through, and
//! the audio thread's side of the banks, [`BankReader`].

use core::fmt;
use core::num::NonZeroUsize;
use std::sync::Arc;

use tutti_graph_controls::{PlaceReader, PlaceSource, PlaceTable, Replacer};
use tutti_graph_node::{BackgroundWork, PrepareContext, PrepareError, RenderMode, Running};
use tutti_nodes_instrument::{InstrumentControls, PatchReader, VoiceFeed};
use tutti_nodes_stream::{VoiceReadingHandle, VoiceReadingWork};
use tutti_param::{Controls, Param};
use tutti_rt_lock::Mutex;
use tutti_rt_seqlock::Generation;
use tutti_soundfont::Bank;
use tutti_stream::VoiceFeeder;
use tutti_units::{Amplitude, Frame, Losses, Samples};
use tutti_voice_allocation::{Patch, Strike, VoiceSpec};

use crate::patch::voices;
use crate::source::BankSource;
use crate::stream::{Paging, Reader, feeder_voices};
use crate::voice::SoundFontVoice;
use crate::{SoundFontConfig, SoundFontInstrument, soundfont_instrument};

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
    stream: VoiceReadingHandle,
    /// The work of the processor the last `reader` made, until the node takes it.
    work: Arc<Mutex<Option<Box<dyn BackgroundWork>>>>,
}

impl Source {
    /// The source of a patch whose new notes sound `bank`, what gives it another, and what the
    /// controls share with the work.
    pub(crate) fn new(bank: Arc<Bank>) -> (Self, Replacer<Bank>, VoiceReadingHandle) {
        let (places, replacer) = PlaceSource::new(bank);
        let stream = VoiceReadingHandle::default();
        let source = Self {
            places,
            stream: stream.clone(),
            work: Arc::default(),
        };
        (source, replacer, stream)
    }

    /// The processor's side, for `polyphony` voices.
    pub(crate) fn reader(
        &self,
        cx: &mut PrepareContext<'_>,
        polyphony: NonZeroUsize,
    ) -> Result<BankReader, PrepareError> {
        let Ok(places) = self.places.reader(cx, polyphony) else {
            return Err(PrepareError::Failed(Box::new(BanksInUse)));
        };
        let source = BankSource::new(self.places.work());
        let (feeder, pages) = VoiceFeeder::new(source, feeder_voices(polyphony));
        let (reader, work) = if cx.config().mode() == RenderMode::Offline {
            (Reader::Offline(Box::new(feeder), cx.error_reporter()), None)
        } else {
            let notifier = cx.notifier();
            let replacer = self.places.work();
            let work = VoiceReadingWork::new(replacer, feeder, &self.stream, notifier.clone());
            let work: Box<dyn BackgroundWork> = Box::new(work);
            (Reader::BackgroundWork(notifier), Some(work))
        };
        *self.work.lock() = work;
        Ok(BankReader {
            places,
            paging: Paging::new(pages, reader, polyphony),
        })
    }

    pub(crate) fn take_work(&self) -> Option<Box<dyn BackgroundWork>> {
        self.work.lock().take()
    }
}

/// The error where a second processor is asked of a SoundFont patch whose first one is still alive.
///
/// An instrument's [`SoundFontControls`] hear one processor. Make another instrument for a second render, such as
/// a bounce.
#[derive(Debug, thiserror::Error)]
#[error("the SoundFont patch's banks are in use by a processor that lives")]
pub struct BanksInUse;

/// The controls of a [`SoundFontInstrument`]: its level, its counts,
/// and its bank.
///
/// Keep them when the node goes into the graph. Clones control the same node, so any thread but
/// the audio thread can have one.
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
/// # The node's work
///
/// The node hands the graph background work, which you run on threads of your own (see
/// `GraphParts::work_queue`). The node takes one table of banks at a time, so a bank set before it has
/// run since the last set **waits** for that work, or for another `set`, to hand it over. The work
/// also lets go of the banks no note sounds any more, and reads the pages of streamed banks.
/// **With the work never run** a waiting bank stays waiting, every bank stays in memory and a
/// streamed note ends where its memory does.
///
/// At most polyphony + 2 banks are kept for the node, and one waiting. A bank let go may stay alive
/// until the next `Graph::reclaim`.
///
/// # A node that does not run
///
/// A node in a graph that is not rendering takes nothing, so only the waiting bank changes. A `set`
/// wakes a sleeping node.
#[derive(Clone, Debug, Controls)]
pub struct SoundFontControls {
    /// The volume of the whole output, as a linear gain: 1 changes nothing.
    ///
    /// It is [`InstrumentControls::level`].
    pub level: Param<Amplitude>,
    /// The controls of the instrument, for what it has lost.
    #[controls(skip)]
    instrument: InstrumentControls,
    #[controls(skip)]
    places: Replacer<Bank>,
    /// What the node was made with, for [`fork`](Self::fork).
    #[controls(skip)]
    config: SoundFontConfig,
    /// The bank the node was given last, shared by the clones, for [`fork`](Self::fork).
    ///
    /// Only the controls lock it, and the audio thread has no use for it: it takes its banks from
    /// the places it reads. The node's work has places of its own and never locks this, so whoever
    /// has this lock may take the places' and never the other way round.
    #[controls(skip)]
    bank_set_last: Arc<Mutex<Arc<Bank>>>,
    #[controls(skip)]
    stream: VoiceReadingHandle,
}

impl SoundFontControls {
    pub(crate) fn new(
        instrument: InstrumentControls,
        places: Replacer<Bank>,
        stream: VoiceReadingHandle,
        config: SoundFontConfig,
        bank: Arc<Bank>,
    ) -> Self {
        Self {
            level: instrument.level.clone(),
            instrument,
            places,
            config,
            bank_set_last: Arc::new(Mutex::new(bank)),
            stream,
        }
    }

    /// Makes new notes sound `bank`.
    ///
    /// The bank is taken now or, where the node has not taken the last table, later, by the
    /// node's work or an offline render. The newest bank wins: one that waits is dropped for it,
    /// and the node never gets it.
    ///
    /// Returns the number to compare [`running`](Self::running) with. It allocates and locks, so
    /// call it off the audio thread. Of two clones that call it at once, one comes last, and its
    /// bank is the one new notes sound.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::sync::Arc;
    /// use tutti_graph_node::tutti_rt_notify::Notifiers;
    /// use tutti_graph_node::{BackgroundWork, Node, WorkContext};
    /// use tutti_nodes_soundfont::{SoundFontConfig, soundfont_instrument};
    /// use tutti_soundfont::BankLoader;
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
    /// let (mut node, controls) = soundfont_instrument(SoundFontConfig::default(), first.clone());
    /// let mut rig = NodeRig::<f32>::prepare(&mut node, RenderConfig::default())?;
    /// // A graph runs the node's work on your threads. Here it is stepped by hand.
    /// let mut work = Node::<f32>::take_work(&mut node).ok_or("a node rendered live has work")?;
    /// # let (notifiers, _tick) = Notifiers::new();
    /// # let (notifier, _listener) = notifiers.notifier();
    /// # let mut cx = WorkContext::new(Frame::ZERO, &notifier);
    ///
    /// let generation = controls.set(load()?);
    /// assert!(!controls.running().generation.has_reached(generation)); // the node has not run yet
    /// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
    /// rig.run(Samples::new(64), start)?;
    /// assert!(controls.running().generation.has_reached(generation));
    ///
    /// // No note sounds the first bank, so the work lets it go.
    /// work.step(&mut cx)?;
    /// rig.run(Samples::new(64), start)?;
    /// work.step(&mut cx)?;
    /// assert_eq!(Arc::strong_count(&first), 1);
    /// # Ok(())
    /// # }
    /// ```
    pub fn set(&self, bank: Arc<Bank>) -> Generation {
        // One lock over both, so that the node and a fork agree on the last.
        let mut bank_set_last = self.bank_set_last.lock();
        *bank_set_last = Arc::clone(&bank);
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
        self.places.running()
    }

    /// Returns another node with the bank set last, the config this one was made with and the
    /// level as they are now, and its controls.
    ///
    /// So it reads the same Group and channel and starts in the same tuning. It has heard no
    /// message, so its channels are as a new node's are, and a later call on either set of
    /// controls does not reach the other. It allocates and locks, so call it off the audio thread.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_soundfont::{SoundFontControls, SoundFontInstrument};
    /// use tutti_units::Amplitude;
    ///
    /// /// A second node like the first, at half its level.
    /// fn quieter(controls: &SoundFontControls) -> (SoundFontInstrument, SoundFontControls) {
    ///     let (node, fork) = controls.fork();
    ///     fork.level.store(Amplitude::clamped(0.5 * controls.level.load().get()));
    ///     (node, fork)
    /// }
    /// ```
    #[must_use]
    pub fn fork(&self) -> (SoundFontInstrument, Self) {
        let bank = Arc::clone(&self.bank_set_last.lock());
        let (node, controls) = soundfont_instrument(self.config, bank);
        controls.level.store(self.level.load());
        (node, controls)
    }

    /// Returns what the instrument has been short of or has left out, since it was made.
    ///
    /// Read it from any thread.
    ///
    /// # Examples
    ///
    /// See the [crate page](crate#examples) for a bank that loads.
    ///
    /// ```
    /// use tutti_nodes_soundfont::{SoundFontControls, SoundFontLosses};
    ///
    /// /// Whether the instrument has sounded everything it was asked to.
    /// fn whole(controls: &SoundFontControls) -> bool {
    ///     controls.losses() == SoundFontLosses::default()
    /// }
    /// ```
    #[must_use]
    pub fn losses(&self) -> SoundFontLosses {
        let losses = self.instrument.losses();
        SoundFontLosses {
            unsent_replies: losses.unsent_replies,
            missing: losses.missing,
        }
    }

    /// Has the node's work open again the samples that failed to read.
    ///
    /// The graph reports each failure once, as a [`WorkError`](tutti_graph_node::WorkError) with
    /// the sample's name, and the work opens it no more until this is called. A sample whose
    /// source panicked stays failed. An offline render reads for itself and takes no retry.
    pub fn retry(&self) {
        self.stream.retry();
    }

    /// Returns the bytes of the page buffers the node's work has alive for streamed banks, as of
    /// its last step.
    ///
    /// This is beside what the banks keep in memory ([`Bank::resident_bytes`]).
    #[must_use]
    pub fn page_bytes(&self) -> usize {
        self.stream.page_bytes()
    }
}

/// What a SoundFont instrument has been short of or has left out, since it was made.
///
/// The counts only grow.
///
/// # Examples
///
/// See [`SoundFontControls::losses`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SoundFontLosses {
    /// Replies not sent because
    /// [`REPLIES_PER_BLOCK`](tutti_nodes_instrument::REPLIES_PER_BLOCK) had gone out, counted as
    /// `refused`.
    pub unsent_replies: Losses,
    /// Frames the voices played without their sample because a page was late.
    pub missing: Samples,
}

/// The audio thread's side of a SoundFont instrument's banks.
///
/// It reads the table in force once a block and reports which of its banks the voices sound.
pub struct BankReader {
    /// Before the paging, which has the pages: fields drop in this order, so the node's work sees
    /// no voice sounding a bank once it finds the pages gone.
    places: PlaceReader<Bank>,
    paging: Paging,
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
        let paging = &mut self.paging;
        self.places
            .read(first, |table| block(&NewNotes(table), table, paging))
    }

    fn report<'a>(&mut self, voices: impl Iterator<Item = &'a SoundFontVoice>) {
        let paging = &mut self.paging;
        paging.start_report();
        self.places.report_sounding_places(voices.map(|voice| {
            paging.report_voice(voice);
            voice.place()
        }));
        paging.finish_report();
        paging.wake_reader();
    }

    fn wakes(&mut self) -> bool {
        self.places.has_new_value() || self.paging.has_swaps()
    }
}
