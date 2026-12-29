//! [`MidiClip`].

use std::sync::Arc;

use crate::readings::{NoteCounters, NoteLosses, NoteReadings};
use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventOutput, EventWriter, FixedRate, Io, Node, PrepareContext, PrepareError,
    Processor, RelativeRate, Running,
};
use tutti_midi_effects::tutti_general_midi::receiver::Modes;
use tutti_midi_effects::{Capacity, ClipTimeline, Counts, MidiClipConfig, MidiClipError};
use tutti_param::Controls;
use tutti_rt_seqlock::Generation;
use tutti_units::{Frame, Losses, Samples};

use crate::clock::stopped_transport;
use crate::stepped::{final_call_rate, write};
use crate::{CLIP_EVENTS, NOTES};
use tutti_graph_controls::{PublishedValueReader, SetError, Setting};
use tutti_graph_transport::{SyncedTransport, TransportSource};
use tutti_rt_lock::Mutex;
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_timeline::Transport;

/// Plays a MIDI clip, a part of a song with its notes placed on beats, at its place in the song
/// and in time with a transport.
///
/// This is [`tutti_midi_effects::ClipPlayer`] as a node; see there for what an event, a seek, a
/// loop wrap, an edge of the clip and a stop send. What it plays is its notes, a [`ClipTimeline`],
/// where one [`MidiClipConfig`] places them. [`MidiClipControls::set`] changes the config and
/// [`MidiClipControls::set_notes`] both, and what is set over what plays is swapped whole at the
/// start of the next call. Other notes, or notes elsewhere in the song, end the notes sounding; a
/// config that only moves the edges around the position does not.
///
/// How a clip is saved, its notes as a MIDI Clip File beside its config, is in
/// [`MidiClipConfig`].
///
/// Where playback starts from a stop inside the clip, what is on the first frame goes out on it.
/// A node that comes into its clip while the song plays without having known of it (a seek, a
/// config set, a node added) does so one frame later, so that another clip on the same output has
/// ended its notes first.
///
/// While the transport is at another rate than the graph (see
/// [Following a transport](crate#following-a-transport)), the node ends what it sounds, and finds
/// its place in the clip again when a transport at the graph's rate plays.
///
/// # Ports
///
/// No input and one event output. It has room for [`CLIP_EVENTS`] events in each largest block, or
/// what [`with_events`](Self::with_events) says. What a block has past that is refused and counted;
/// a Note Off is kept and sent later.
///
/// # Latency, tail and idle
///
/// No latency. It rests while the transport is stopped and nothing is to be returned.
///
/// # Examples
///
/// A note half a beat into a clip on beat 1 comes out on frame 36 000:
///
/// ```
/// use tutti_nodes_midi::tutti_midi_file::clip::Timeline;
/// use tutti_nodes_midi::{ClipTimeline, MidiClip, MidiClipConfig};
/// # use tutti_graph_node::{Alignment, Arrival, Node, OutputFrame, RenderConfig, testing::NodeRig};
/// # use tutti_ump::midi1::{MidiChannel, channel_voice::NoteNumber};
/// # use tutti_ump::midi2::{ChannelVoice, Velocity};
/// # use tutti_ump::{Message, Ump};
/// # use tutti_units::{Frame, Samples};
/// # let packet = |message| Ump::from(Message::midi2(MidiChannel::MIN, message));
/// # let note_on = |key| packet(ChannelVoice::note_on(NoteNumber::new(key).unwrap(), Velocity::MAX));
/// # let note_off = |key| packet(ChannelVoice::note_off(NoteNumber::new(key).unwrap(), Velocity::MAX));
/// # let started = |heard: &[(u64, Ump)]| -> Vec<(u64, u8)> {
/// #     heard.iter()
/// #         .filter_map(|(frame, p)| Some((*frame, p.decode().ok()?.started_note()?.1.get())))
/// #         .collect()
/// # };
/// # // Runs the node alone for `blocks` blocks of the largest size, sends `input` at frame 0 and
/// # // returns what came out, each packet with its frame.
/// # fn play(node: &mut impl Node<f32>, input: &[Ump], blocks: u64) -> Result<Vec<(u64, Ump)>, Box<dyn std::error::Error>> {
/// #     let config = RenderConfig::default();
/// #     let frames = Samples::new(config.max_block().get());
/// #     let mut rig = NodeRig::prepare(node, config)?;
/// #     let inputs = rig.declaration().event_inputs().indices::<1>().ok();
/// #     let [output] = rig.declaration().event_outputs().indices()?;
/// #     let mut heard = Vec::new();
/// #     for block in 0..blocks {
/// #         if let Some([port]) = inputs {
/// #             rig.event_input_mut(port).clear();
/// #             for &value in input.iter().filter(|_| block == 0) {
/// #                 let at = tutti_events::Timed { offset: Samples::ZERO, value };
/// #                 rig.event_input_mut(port).events_mut(frames).push(at)?;
/// #             }
/// #         }
/// #         let first = block * frames.get() as u64;
/// #         rig.run(frames, OutputFrame::new(Frame::new(first), Alignment::ZERO, Arrival::ZERO))?;
/// #         for event in rig.event_output(output).events(frames).iter() {
/// #             heard.push((first + event.offset.get() as u64, *event.value));
/// #         }
/// #     }
/// #     Ok(heard)
/// # }
/// # use tutti_nodes_midi::TransportPublisher;
/// # use tutti_nodes_midi::tutti_timeline::{Playback, Transport};
/// # use tutti_tempo::TempoMap;
/// # use tutti_units::{Beat, Bpm, SampleRate};
/// // A transport at 120 beats a minute, playing from beat 0.
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let transport = Transport::new(tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512))
///     .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })
///     .unwrap();
/// let session = TransportPublisher::new(transport);
///
/// let mut timeline = Timeline::default();
/// timeline.packets = vec![(Beat::new(0.5), note_on(60))];
/// let notes = ClipTimeline::try_from(&timeline)?;
///
/// let config = MidiClipConfig::new(Beat::new(1.0));
/// let (mut node, _controls) = MidiClip::new(&session, notes, config)?;
/// let heard = play(&mut node, &[], 71)?;
/// assert_eq!(started(&heard), [(36_000, 60)]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct MidiClip {
    transport: TransportSource,
    cell: Arc<Cell>,
    counters: NoteCounters,
    transport_losses: SharedCounterWriter<Losses>,
}

/// What a node, its processors and its controls share.
struct Cell {
    published: Setting<Published>,
    current: Mutex<Current>,
    notes: NoteReadings,
    transport_losses: SharedCounter<Losses>,
}

impl std::fmt::Debug for Cell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cell").finish_non_exhaustive()
    }
}

/// The clip as a processor takes it.
#[derive(Clone)]
struct Published {
    /// Made for the node's modes.
    notes: ClipTimeline,
    config: MidiClipConfig,
    /// Counts the clips whose notes are other ones, or stand elsewhere in the song.
    notes_version: u64,
}

/// The clip set last, and what the node was made with.
struct Current {
    /// As they were given.
    notes: ClipTimeline,
    config: MidiClipConfig,
    /// `notes` made for the node's modes. Kept, so that the same notes given again are not made
    /// anew.
    made: Arc<ClipTimeline>,
    notes_version: u64,
    settings: Settings,
}

/// What the builder methods of a [`MidiClip`] set.
#[derive(Clone, Copy)]
struct Settings {
    tuning: Capacity,
    modes: Modes,
    notes: usize,
    events: u32,
}

/// Makes `notes` ones for players of `modes`, so that a jump in them reads a bounded part of them.
fn made_for(notes: &ClipTimeline, modes: Modes) -> Arc<ClipTimeline> {
    let notes = notes.clone();
    Arc::new(if notes.modes() == modes {
        notes
    } else {
        notes.with_modes(modes)
    })
}

/// Whether a player of `old` has to chase anew to play `new`, each the notes as a processor plays
/// them and their config.
fn is_other_notes_or_place(
    old: (&ClipTimeline, MidiClipConfig),
    new: (&ClipTimeline, MidiClipConfig),
) -> bool {
    // Trimming the left edge moves both beats by as much, which a sum of beats does not keep to
    // the last bit.
    let shift = |config: MidiClipConfig| config.start.get() - config.content_start.get();
    (shift(old.1) - shift(new.1)).abs() > 1e-9 || old.0 != new.0
}

/// What a [`MidiClip`] did not send as the clip had it.
///
/// Each count is from when the node was made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct MidiClipLosses {
    /// The Note Ons and other messages refused, and the Note Offs sent late.
    pub notes: Losses,
    /// The Note Offs that matched no Note On, and were not sent. A seek, a loop wrap and an edge
    /// of the clip end notes before their own Note Off, so these are not all faults.
    pub unmatched_note_offs: Losses,
    /// Changes of the transport the node did not follow, as for
    /// [`SyncedNoteLosses`](crate::SyncedNoteLosses::transport).
    pub transport: Losses,
}

/// The controls of a [`MidiClip`]: sets what it plays, and tells how it is doing.
///
/// A clip has no parameter cells, so [`params`](tutti_param::Controls::params) lists none: what
/// it plays is its notes and one [`MidiClipConfig`].
///
/// Clones are of the same node, and any of them can be used from any thread but the audio thread.
///
/// # Examples
///
/// ```
/// use tutti_nodes_midi::{ClipTimeline, MidiClip, MidiClipConfig, TransportPublisher};
/// # use tutti_nodes_midi::tutti_timeline::Transport;
/// # use tutti_tempo::TempoMap;
/// # use tutti_units::{Beat, BeatDuration, Bpm, SampleRate, Samples};
/// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// # let transport = TransportPublisher::new(Transport::new(
/// #     tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512),
/// # ));
///
/// let config = MidiClipConfig::new(Beat::ZERO);
/// let (node, controls) = MidiClip::new(&transport, ClipTimeline::default(), config)?;
///
/// let generation = controls.set(controls.config().with_length(BeatDuration::new(4.0)))?;
/// // The node is in no graph yet, so the change does not run.
/// assert!(!controls.running().generation.has_reached(generation));
/// assert_eq!(controls.losses(), Default::default());
/// # let _ = node;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, Controls)]
pub struct MidiClipControls {
    #[controls(skip)]
    cell: Arc<Cell>,
}

impl MidiClipControls {
    /// Gives the node another config, keeps its notes, and returns the generation of the change.
    ///
    /// [`running`](Self::running) reaches the generation once the node plays it.
    ///
    /// It allocates and frees, so do not call it on the audio thread.
    ///
    /// # Errors
    ///
    /// Returns [`SetError::RefusedByCheck`] with the config and why, and changes nothing.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_nodes_midi::{ClipTimeline, MidiClip, MidiClipConfig, TransportPublisher};
    /// # use tutti_nodes_midi::tutti_timeline::Transport;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, BeatDuration, Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = TransportPublisher::new(Transport::new(
    /// #     tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512),
    /// # ));
    /// # let config = MidiClipConfig::new(Beat::ZERO);
    /// # let (_node, controls) = MidiClip::new(&transport, ClipTimeline::default(), config)?;
    /// let none = controls.config().with_length(BeatDuration::new(0.0));
    /// let refused = controls.set(none).unwrap_err();
    /// assert_eq!(refused.into_value(), none);
    /// assert_eq!(controls.config().length, None);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn set(
        &self,
        config: MidiClipConfig,
    ) -> Result<Generation, SetError<MidiClipConfig, MidiClipError>> {
        let mut current = self.cell.current.lock();
        let notes = current.notes.clone();
        self.set_under_lock(&mut current, notes, config)
            .map_err(|error| match error {
                SetError::RefusedByCheck {
                    value: (_, value),
                    reason,
                } => SetError::RefusedByCheck { value, reason },
                SetError::ChangedMeanwhile { value: (_, value) } => {
                    SetError::ChangedMeanwhile { value }
                }
            })
    }

    /// Returns whether [`set`](Self::set) would take `config`.
    ///
    /// # Errors
    ///
    /// Returns the [`MidiClipError`] that `set` would refuse it with.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_nodes_midi::{ClipTimeline, MidiClip, MidiClipConfig, MidiClipError};
    /// # use tutti_nodes_midi::TransportPublisher;
    /// # use tutti_nodes_midi::tutti_timeline::Transport;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = TransportPublisher::new(Transport::new(
    /// #     tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512),
    /// # ));
    /// # let config = MidiClipConfig::new(Beat::ZERO);
    /// # let (_node, controls) = MidiClip::new(&transport, ClipTimeline::default(), config)?;
    /// let mut config = controls.config();
    /// config.start = Beat::new(f64::NAN);
    /// assert_eq!(controls.check(&config), Err(MidiClipError::Start));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn check(&self, config: &MidiClipConfig) -> Result<(), MidiClipError> {
        config.check()
    }

    /// Gives the node other notes and another config, in one step, and returns the generation of
    /// the change.
    ///
    /// Notes made for other modes than the node's ([`ClipTimeline::modes`]) get their index made
    /// anew for them, on the caller's thread, which can take long for long notes. Notes made with
    /// the node's modes ([`ClipTimeline::with_modes`]) avoid it. Notes equal to those set last are
    /// not made again.
    ///
    /// It allocates and frees, so do not call it on the audio thread.
    ///
    /// # Errors
    ///
    /// Returns [`SetError::RefusedByCheck`] with the notes, the config and why, and changes
    /// nothing.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_nodes_midi::{ClipTimeline, MidiClip, MidiClipConfig, TransportPublisher};
    /// # use tutti_nodes_midi::tutti_timeline::Transport;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, BeatDuration, Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = TransportPublisher::new(Transport::new(
    /// #     tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512),
    /// # ));
    /// # let config = MidiClipConfig::new(Beat::ZERO);
    /// # let (_node, controls) = MidiClip::new(&transport, ClipTimeline::default(), config)?;
    /// # use tutti_nodes_midi::tutti_midi_file::clip::Timeline;
    /// # // A MIDI 1.0 Note On of middle C on beat 0.
    /// # let mut timeline = Timeline::default();
    /// # timeline.packets = vec![(Beat::ZERO, tutti_ump::Ump::masked([0x2090_3C64, 0, 0, 0]))];
    /// # let middle_c = ClipTimeline::try_from(&timeline)?;
    /// let longer = controls.config().with_length(BeatDuration::new(4.0));
    /// controls.set_notes(middle_c.clone(), longer)?;
    /// assert_eq!((controls.notes(), controls.config()), (middle_c, longer));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn set_notes(
        &self,
        notes: ClipTimeline,
        config: MidiClipConfig,
    ) -> Result<Generation, SetError<(ClipTimeline, MidiClipConfig), MidiClipError>> {
        self.set_under_lock(&mut self.cell.current.lock(), notes, config)
    }

    /// Sets what `to` changes of `from`, and leaves the rest of the clip as it is, in one step:
    /// a [`set`](Self::set) from another thread comes before or after all of it. The notes are
    /// taken from `to` if they differ from those of `from`, in their packets or their
    /// [modes](ClipTimeline::modes); the config as [`MidiClipConfig::apply_changes`] takes it.
    ///
    /// Notes taken from `to` that are made for other modes than the node's get their index made
    /// anew, as in [`set_notes`](Self::set_notes).
    ///
    /// # Errors
    ///
    /// As [`set_notes`](Self::set_notes). The error gives back what was refused: the clip in force
    /// with the changes applied.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_nodes_midi::{ClipTimeline, MidiClip, MidiClipConfig, TransportPublisher};
    /// # use tutti_nodes_midi::tutti_timeline::Transport;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, BeatDuration, Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = TransportPublisher::new(Transport::new(
    /// #     tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512),
    /// # ));
    /// # let config = MidiClipConfig::new(Beat::ZERO);
    /// # let (_node, controls) = MidiClip::new(&transport, ClipTimeline::default(), config)?;
    /// # use tutti_nodes_midi::tutti_midi_file::clip::Timeline;
    /// # // A MIDI 1.0 Note On of middle C on beat 0.
    /// # let mut timeline = Timeline::default();
    /// # timeline.packets = vec![(Beat::ZERO, tutti_ump::Ump::masked([0x2090_3C64, 0, 0, 0]))];
    /// # let middle_c = ClipTimeline::try_from(&timeline)?;
    /// let described = (ClipTimeline::default(), MidiClipConfig::new(Beat::ZERO));
    /// controls.set(controls.config().with_length(BeatDuration::new(8.0)))?;
    ///
    /// let mut later = (middle_c.clone(), described.1);
    /// later.1.start = Beat::new(4.0);
    /// controls.set_changes(&described, &later)?;
    /// assert_eq!(controls.notes(), middle_c);
    /// assert_eq!(controls.config().start, Beat::new(4.0));
    /// assert_eq!(controls.config().length, Some(BeatDuration::new(8.0)));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn set_changes(
        &self,
        from: &(ClipTimeline, MidiClipConfig),
        to: &(ClipTimeline, MidiClipConfig),
    ) -> Result<Generation, SetError<(ClipTimeline, MidiClipConfig), MidiClipError>> {
        let mut current = self.cell.current.lock();
        let (notes, config) = current.changed(from, to);
        self.set_under_lock(&mut current, notes, config)
    }

    /// Returns what [`set_changes`](Self::set_changes) would answer now, and changes nothing.
    ///
    /// # Errors
    ///
    /// Returns the error `set_changes` would.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_nodes_midi::{ClipTimeline, MidiClip, MidiClipConfig, TransportPublisher};
    /// # use tutti_nodes_midi::tutti_timeline::Transport;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, BeatDuration, Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = TransportPublisher::new(Transport::new(
    /// #     tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512),
    /// # ));
    /// # let config = MidiClipConfig::new(Beat::ZERO);
    /// # let (_node, controls) = MidiClip::new(&transport, ClipTimeline::default(), config)?;
    /// let from = controls.notes_and_config();
    /// let to = (from.0.clone(), from.1.with_length(BeatDuration::new(0.0)));
    /// assert!(controls.check_changes(&from, &to).is_err());
    /// assert_eq!(controls.config().length, None);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn check_changes(
        &self,
        from: &(ClipTimeline, MidiClipConfig),
        to: &(ClipTimeline, MidiClipConfig),
    ) -> Result<(), SetError<(ClipTimeline, MidiClipConfig), MidiClipError>> {
        let (notes, config) = self.cell.current.lock().changed(from, to);
        checked(notes, config).map(drop)
    }

    /// Makes `notes` and `config` the clip in force, or changes nothing.
    fn set_under_lock(
        &self,
        current: &mut Current,
        notes: ClipTimeline,
        config: MidiClipConfig,
    ) -> Result<Generation, SetError<(ClipTimeline, MidiClipConfig), MidiClipError>> {
        let (notes, config) = checked(notes, config)?;
        let made = if notes == current.notes {
            Arc::clone(&current.made)
        } else {
            made_for(&notes, current.settings.modes)
        };
        Ok(self.cell.publish(current, notes, config, made))
    }

    /// Returns the config set last.
    ///
    /// Another thread can set other notes and another config between this and
    /// [`notes`](Self::notes). To save a clip, or to say what it has to
    /// [`check_changes`](Self::check_changes) and [`set_changes`](Self::set_changes), read both at
    /// once with [`notes_and_config`](Self::notes_and_config).
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_nodes_midi::{ClipTimeline, MidiClip, MidiClipConfig, TransportPublisher};
    /// # use tutti_nodes_midi::tutti_timeline::Transport;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, BeatDuration, Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = TransportPublisher::new(Transport::new(
    /// #     tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512),
    /// # ));
    /// # let config = MidiClipConfig::new(Beat::ZERO);
    /// # let (_node, controls) = MidiClip::new(&transport, ClipTimeline::default(), config)?;
    /// assert_eq!(controls.config(), config);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn config(&self) -> MidiClipConfig {
        self.cell.current.lock().config
    }

    /// Returns the notes set last, as they were given. A clone shares its packets.
    ///
    /// To have them with the config that goes with them, read both at once with
    /// [`notes_and_config`](Self::notes_and_config).
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_nodes_midi::{ClipTimeline, MidiClip, MidiClipConfig, TransportPublisher};
    /// # use tutti_nodes_midi::tutti_timeline::Transport;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, BeatDuration, Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = TransportPublisher::new(Transport::new(
    /// #     tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512),
    /// # ));
    /// # let config = MidiClipConfig::new(Beat::ZERO);
    /// # let (_node, controls) = MidiClip::new(&transport, ClipTimeline::default(), config)?;
    /// assert_eq!(controls.notes(), ClipTimeline::default());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn notes(&self) -> ClipTimeline {
        self.cell.current.lock().notes.clone()
    }

    /// Returns the notes and the config set last, both from one reading of the clip: what to save,
    /// and what to give [`check_changes`](Self::check_changes) and
    /// [`set_changes`](Self::set_changes) as what the clip has.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_nodes_midi::{ClipTimeline, MidiClip, MidiClipConfig, TransportPublisher};
    /// # use tutti_nodes_midi::tutti_timeline::Transport;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = TransportPublisher::new(Transport::new(
    /// #     tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512),
    /// # ));
    /// let config = MidiClipConfig::new(Beat::new(4.0));
    /// let (_node, controls) = MidiClip::new(&transport, ClipTimeline::default(), config)?;
    /// assert_eq!(controls.notes_and_config(), (ClipTimeline::default(), config));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn notes_and_config(&self) -> (ClipTimeline, MidiClipConfig) {
        let current = self.cell.current.lock();
        (current.notes.clone(), current.config)
    }

    /// Returns the config the node plays, by its generation, and the first frame it played it.
    ///
    /// # Examples
    ///
    /// See [`MidiClipControls`](Self#examples).
    #[must_use]
    pub fn running(&self) -> Running {
        self.cell.published.running()
    }

    /// Returns what the node did not send as the clip had it.
    ///
    /// # Examples
    ///
    /// See [`MidiClipControls`](Self#examples).
    #[must_use]
    pub fn losses(&self) -> MidiClipLosses {
        let NoteLosses {
            notes,
            unmatched_note_offs,
            ..
        } = self.cell.notes.losses();
        MidiClipLosses {
            notes,
            unmatched_note_offs,
            transport: self.cell.transport_losses.get(),
        }
    }

    /// Makes a second node with the notes and the config of this one and what its builder methods
    /// set, which follows `transport`. Use it for an offline render beside the one that plays.
    ///
    /// # Errors
    ///
    /// Returns a [`MidiClipError`] as [`MidiClip::new`] does.
    ///
    /// # Examples
    ///
    /// ```
    /// # use tutti_nodes_midi::{ClipTimeline, MidiClip, MidiClipConfig, TransportPublisher};
    /// # use tutti_nodes_midi::tutti_timeline::Transport;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = TransportPublisher::new(Transport::new(
    /// #     tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512),
    /// # ));
    /// # let offline = TransportPublisher::new(Transport::new(
    /// #     TempoMap::constant(Bpm::new(120.0).unwrap()), Default::default(),
    /// #     SampleRate::HZ_48000, Samples::new(512),
    /// # ));
    /// let config = MidiClipConfig::new(Beat::ZERO);
    /// let (_node, controls) = MidiClip::new(&transport, ClipTimeline::default(), config)?;
    /// let (_second, others) = controls.fork(&offline)?;
    /// assert_eq!(others.config(), controls.config());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn fork(
        &self,
        transport: impl Into<TransportSource>,
    ) -> Result<(MidiClip, MidiClipControls), MidiClipError> {
        let (notes, config, made, settings) = {
            let current = self.cell.current.lock();
            let made = Arc::clone(&current.made);
            let notes = current.notes.clone();
            (notes, current.config, made, current.settings)
        };
        MidiClip::with_settings(transport.into(), notes, config, made, settings)
    }
}

/// `notes` and `config` as a clip a node can play, or the refusal that gives them back.
fn checked(
    notes: ClipTimeline,
    config: MidiClipConfig,
) -> Result<(ClipTimeline, MidiClipConfig), SetError<(ClipTimeline, MidiClipConfig), MidiClipError>>
{
    match config.check() {
        Ok(()) => Ok((notes, config)),
        Err(reason) => Err(SetError::RefusedByCheck {
            value: (notes, config),
            reason,
        }),
    }
}

impl Current {
    /// The clip in force with what `to` changes of `from`.
    fn changed(
        &self,
        from: &(ClipTimeline, MidiClipConfig),
        to: &(ClipTimeline, MidiClipConfig),
    ) -> (ClipTimeline, MidiClipConfig) {
        let notes = if to.0 == from.0 { &self.notes } else { &to.0 };
        let mut config = self.config;
        config.apply_changes(&from.1, &to.1);
        (notes.clone(), config)
    }
}

impl Cell {
    /// Makes `notes` and `config`, which the caller checked, the clip in force, with `made` as the
    /// notes a processor plays.
    fn publish(
        &self,
        current: &mut Current,
        notes: ClipTimeline,
        config: MidiClipConfig,
        made: Arc<ClipTimeline>,
    ) -> Generation {
        let before = (&*current.made, current.config);
        current.notes_version += u64::from(is_other_notes_or_place(before, (&made, config)));
        let played = ClipTimeline::clone(&made);
        current.notes = notes;
        current.config = config;
        current.made = made;
        self.published.set(Published {
            notes: played,
            config,
            notes_version: current.notes_version,
        })
    }
}

impl MidiClip {
    /// Creates a node that plays `notes` where `config` places them, by what `transport`
    /// publishes, and its controls.
    ///
    /// See [`MidiClip`] for an example. Notes made for other modes than General MIDI 2's
    /// ([`ClipTimeline::modes`]) get their index made anew, on the caller's thread, which can take
    /// long for long notes. Notes made with the node's modes ([`ClipTimeline::with_modes`]) avoid
    /// it, here and in [`with_modes`](Self::with_modes).
    ///
    /// # Errors
    ///
    /// Returns the [`MidiClipError`] of [`MidiClipConfig::check`].
    pub fn new(
        transport: impl Into<TransportSource>,
        notes: ClipTimeline,
        config: MidiClipConfig,
    ) -> Result<(Self, MidiClipControls), MidiClipError> {
        let settings = Settings {
            tuning: Capacity::DEFAULT,
            modes: ClipTimeline::default().modes(),
            notes: NOTES,
            events: CLIP_EVENTS,
        };
        config.check()?;
        let made = made_for(&notes, settings.modes);
        Self::with_settings(transport.into(), notes, config, made, settings)
    }

    fn with_settings(
        transport: TransportSource,
        notes: ClipTimeline,
        config: MidiClipConfig,
        made: Arc<ClipTimeline>,
        settings: Settings,
    ) -> Result<(Self, MidiClipControls), MidiClipError> {
        config.check()?;
        let (counters, readings) = NoteReadings::new();
        let (transport_losses, transport_count) = shared_counter();
        let cell = Arc::new(Cell {
            published: Setting::new(Published {
                notes: ClipTimeline::clone(&made),
                config,
                notes_version: 0,
            }),
            current: Mutex::new(Current {
                notes,
                config,
                made,
                notes_version: 0,
                settings,
            }),
            notes: readings,
            transport_losses: transport_count,
        });
        let node = Self {
            transport,
            cell: Arc::clone(&cell),
            counters,
            transport_losses,
        };
        Ok((node, MidiClipControls { cell }))
    }

    /// Returns the node reading its clips as a device of `modes` does: those of the instrument
    /// its output goes to ([`tutti_midi_effects::ClipPlayer::with_modes`], which also says which
    /// to give). Without this it is a General MIDI 2 device and nothing else.
    ///
    /// An instrument says its own modes, and an app passes them on: `VoiceConfig::modes()` of
    /// `tutti-voice-allocation`, for the synthesizers, the SoundFont and the CV instruments, and
    /// `SfzConfig::MODES` of `tutti-nodes-sfz`.
    ///
    /// The notes in force are worked out for `modes` in this call, and those
    /// [set](MidiClipControls::set_notes) later in their call, unless they were made with them
    /// ([`ClipTimeline::with_modes`]). That is done on the caller's thread, and can take long for
    /// long notes.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::{ClipTimeline, MidiClip, MidiClipConfig};
    /// use tutti_nodes_midi::tutti_general_midi::receiver::{InitializedMode, Modes};
    /// use tutti_nodes_midi::tutti_midi_effects::tutti_midi1::receiver::PedalsAndModes;
    /// # use tutti_nodes_midi::TransportPublisher;
    /// # use tutti_nodes_midi::tutti_timeline::Transport;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let session = TransportPublisher::new(Transport::new(
    /// #     tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512),
    /// # ));
    /// // An SFZ instrument plays the output.
    /// let sfz = Modes::Own(InitializedMode::PLAIN, PedalsAndModes::Keep);
    /// let config = MidiClipConfig::new(Beat::ZERO);
    /// let (node, controls) = MidiClip::new(&session, ClipTimeline::default(), config)?;
    /// let node = node.with_modes(sfz);
    /// # let _ = (node, controls);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_modes(self, modes: Modes) -> Self {
        {
            let mut current = self.cell.current.lock();
            current.settings.modes = modes;
            if current.made.modes() != modes {
                let (notes, config) = (current.notes.clone(), current.config);
                let made = made_for(&notes, modes);
                self.cell.publish(&mut current, notes, config, made);
            }
        }
        self
    }

    /// Returns the node with room for `tuning`'s tuning programs (one bank of 128 without this).
    ///
    /// The room is in the receiver that reads the node's chases (the messages that bring a
    /// synthesizer up to the song's position). [`tutti_midi_effects::ClipPlayer::with_tuning`] says
    /// what it costs.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::{Capacity, ClipTimeline, Count, MidiClip, MidiClipConfig};
    /// use tutti_units::{Frame, Samples};
    /// # use tutti_nodes_midi::TransportPublisher;
    /// # use tutti_nodes_midi::tutti_timeline::{Playback, Transport};
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, Bpm, SampleRate};
    /// // A transport at 120 beats a minute, playing from beat 0.
    /// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// let transport = Transport::new(tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512))
    ///     .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })
    ///     .unwrap();
    /// let session = TransportPublisher::new(transport);
    ///
    /// let config = MidiClipConfig::new(Beat::ZERO);
    /// let (node, _controls) = MidiClip::new(&session, ClipTimeline::default(), config)?;
    /// let room = Capacity::new(Count::new(2).unwrap(), Count::new(128).unwrap());
    /// let node = node.with_tuning(room);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_tuning(self, tuning: Capacity) -> Self {
        self.cell.current.lock().settings.tuning = tuning;
        self
    }

    /// Returns the node keeping at most `notes` notes sounding, instead of [`NOTES`].
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::{ClipTimeline, MidiClip, MidiClipConfig};
    /// use tutti_units::{Frame, Samples};
    /// # use tutti_nodes_midi::TransportPublisher;
    /// # use tutti_nodes_midi::tutti_timeline::{Playback, Transport};
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, Bpm, SampleRate};
    /// // A transport at 120 beats a minute, playing from beat 0.
    /// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// let transport = Transport::new(tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512))
    ///     .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })
    ///     .unwrap();
    /// let session = TransportPublisher::new(transport);
    ///
    /// let config = MidiClipConfig::new(Beat::ZERO);
    /// let (node, _controls) = MidiClip::new(&session, ClipTimeline::default(), config)?;
    /// let node = node.with_capacity(32);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_capacity(self, notes: usize) -> Self {
        self.cell.current.lock().settings.notes = notes;
        self
    }

    /// Returns the node with room for `events` events in each largest block, instead of
    /// [`CLIP_EVENTS`].
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::{ClipTimeline, MidiClip, MidiClipConfig};
    /// use tutti_units::{Frame, Samples};
    /// # use tutti_nodes_midi::TransportPublisher;
    /// # use tutti_nodes_midi::tutti_timeline::{Playback, Transport};
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, Bpm, SampleRate};
    /// // A transport at 120 beats a minute, playing from beat 0.
    /// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// let transport = Transport::new(tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512))
    ///     .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })
    ///     .unwrap();
    /// let session = TransportPublisher::new(transport);
    ///
    /// let config = MidiClipConfig::new(Beat::ZERO);
    /// let (node, _controls) = MidiClip::new(&session, ClipTimeline::default(), config)?;
    /// let node = node.with_events(4096);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_events(self, events: u32) -> Self {
        self.cell.current.lock().settings.events = events;
        self
    }
}

impl<F: Float> Node<F> for MidiClip {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let (settings, notes_version) = {
            let current = self.cell.current.lock();
            (current.settings, current.notes_version)
        };
        let rate = FixedRate::new(settings.events).unwrap_or(FixedRate::MAX);
        let mut ports = Declaration::new();
        let output = ports.event_output(RelativeRate::new(rate));
        let mut effect = tutti_midi_effects::ClipPlayer::new(settings.notes);
        // The receiver is made with the default's room.
        if settings.tuning != Capacity::DEFAULT {
            effect = effect.with_tuning(settings.tuning);
        }
        effect = effect.with_modes(settings.modes);
        ports.set_final_call(final_call_rate(effect.max_releases()));
        let processor = MidiClipProcessor {
            output,
            effect,
            transport: SyncedTransport::new(&self.transport, self.transport_losses.clone(), cx)
                .map_err(PrepareError::failed)?,
            stopped: Box::new(stopped_transport(cx)),
            clip: self.cell.published.reader(cx),
            notes_version,
            readings: self.counters.clone(),
            seen: Counts::default(),
        };
        Ok((ports, Box::new(processor)))
    }
}

struct MidiClipProcessor {
    output: EventOutput,
    effect: tutti_midi_effects::ClipPlayer,
    transport: SyncedTransport,
    /// What the effect reads while the transport is at another rate than the graph's.
    stopped: Box<Transport>,
    clip: PublishedValueReader<Published>,
    /// The version of the notes the effect last read.
    notes_version: u64,
    readings: NoteCounters,
    seen: Counts,
}

impl<F: Float> Processor<F> for MidiClipProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let start = io.output_frame();
        let block = start..start + io.block_frames();
        let Self {
            output,
            effect,
            transport,
            stopped,
            clip,
            notes_version,
            ..
        } = self;
        let idle = clip.read_new(start, |published, _| {
            if published.notes_version != *notes_version {
                *notes_version = published.notes_version;
                effect.clip_replaced();
            }
            transport.read(block.clone(), |transport| {
                let transport = transport.unwrap_or(stopped);
                let mut out = io.event_output(*output);
                for (span, transport) in transport.spans(block.clone()) {
                    effect.process(
                        &published.notes,
                        &published.config,
                        transport,
                        span,
                        write(&mut out, start),
                    );
                }
                effect.is_idle(transport.at(block.end))
            })
        });
        self.readings.add(self.effect.counts(), &mut self.seen);
        if idle {
            io.report_idle();
        }
    }

    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        let mut out = io.event_output(self.output);
        self.effect
            .for_each_release(|packet| out.push_at(Samples::ZERO, packet).is_ok());
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        self.effect
            .for_each_release(|packet| events.push_at(Samples::ZERO, packet).is_ok());
    }

    fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        self.transport.wakes(first, frames) || self.clip.has_new_value()
    }
}

#[cfg(test)]
mod tests {
    use tutti_graph_transport::TransportPublisher;
    use tutti_midi_effects::tutti_general_midi::receiver::InitializedMode;
    use tutti_midi_effects::tutti_midi1::receiver::PedalsAndModes;
    use tutti_tempo::TempoMap;
    use tutti_units::{Beat, BeatDuration, Bpm, SampleRate};

    use super::*;

    fn made(controls: &MidiClipControls) -> Arc<ClipTimeline> {
        Arc::clone(&controls.cell.current.lock().made)
    }

    #[test]
    fn notes_are_made_for_the_nodes_modes_once() {
        let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
        let transport = TransportPublisher::new(Transport::new(
            tempo,
            Default::default(),
            SampleRate::HZ_48000,
            Samples::new(512),
        ));
        let own = Modes::Own(InitializedMode::PLAIN, PedalsAndModes::Keep);
        let notes = ClipTimeline::default();
        let config = MidiClipConfig::new(Beat::ZERO);
        let (node, controls) = MidiClip::new(&transport, notes.clone(), config).unwrap();
        let _node = node.with_modes(own);
        let first = made(&controls);
        assert_eq!(first.modes(), own);
        // The notes given back are as they were given.
        assert_eq!(controls.notes(), notes);

        // The same notes again, a move, and a change of the length from elsewhere.
        controls.set_notes(notes.clone(), config).unwrap();
        let mut moved = config;
        moved.start = Beat::new(4.0);
        controls.set(moved).unwrap();
        let longer = config.with_length(BeatDuration::new(8.0));
        controls
            .set_changes(&(notes.clone(), config), &(notes.clone(), longer))
            .unwrap();
        assert!(Arc::ptr_eq(&made(&controls), &first));
        // And a fork of the node.
        let (_fork, forked) = controls.fork(&transport).unwrap();
        assert!(Arc::ptr_eq(&made(&forked), &first));

        // Notes of other modes are other ones, and what is set is made for the node's.
        let other = notes.clone().with_modes(own);
        controls
            .set_changes(&(notes.clone(), config), &(other.clone(), config))
            .unwrap();
        assert_eq!(controls.notes(), other);
        assert!(!Arc::ptr_eq(&made(&controls), &first));
        controls.set_notes(notes.clone(), config).unwrap();
        assert_eq!(controls.notes(), notes);
        assert_eq!(made(&controls).modes(), own);
    }
}
