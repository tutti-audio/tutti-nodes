//! [`ClipPlayer`].

use crate::readings::{NoteCounters, NoteReadings};
use tutti_buffers::Float;
use tutti_graph_node::{
    Declaration, EventOutput, EventWriter, FixedRate, Io, Node, PrepareContext, PrepareError,
    Processor, RelativeRate,
};
use tutti_midi_effects::tutti_general_midi::receiver::Modes;
use tutti_midi_effects::{Capacity, ClipTimeline, Counts, MidiClipConfig};
use tutti_param::Controls;
use tutti_units::{Beat, Frame, Losses, Samples};

use crate::clock::stopped_transport;
use crate::stepped::{final_call_rate, write};
use crate::{CLIP_EVENTS, NOTES};
use tutti_nodes_control::{PublishedValueReader, Setting, SyncedTransport, TransportSource};
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_timeline::Transport;

/// Plays a clip, a part of a song with its notes placed on beats, in time with a transport.
///
/// This is [`tutti_midi_effects::ClipPlayer`] as a node; see there for what an event, a seek, a
/// loop wrap, another clip and a stop send. Each event comes out on the frame of its beat. A clip
/// set over the one playing is swapped whole at the start of the next call.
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
/// A note on beat 0 of a song that starts to play comes out on frame 1, as a player comes into
/// its clip one frame after a play ([`tutti_midi_effects::ClipPlayer`]):
///
/// ```
/// use tutti_nodes_midi::tutti_midi_file::clip::Timeline;
/// use tutti_nodes_midi::{ClipPlayer, ClipTimeline};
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
/// timeline.packets = vec![(Beat::ZERO, note_on(60))];
/// let clip = ClipTimeline::try_from(&timeline)?;
///
/// let (mut node, _controls) = ClipPlayer::new(&session, clip);
/// let heard = play(&mut node, &[], 1)?;
/// assert_eq!(started(&heard), [(1, 60)]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct ClipPlayer {
    transport: TransportSource,
    clip: Setting<ClipTimeline>,
    tuning: Capacity,
    /// `None` for the player's own.
    modes: Option<Modes>,
    notes: usize,
    events: u32,
    counters: NoteCounters,
    transport_losses: SharedCounterWriter<Losses>,
}

/// The counts of a [`ClipPlayer`]. A clone reads the same counts.
#[derive(Clone, Debug)]
pub struct ClipPlayerReadings {
    /// What the node refused and sent late.
    ///
    /// The Note Off of a note that a seek or a loop wrap already ended counts as unmatched.
    pub notes: NoteReadings,
    /// Transport changes the node did not follow.
    ///
    /// As for [`ArpeggiatorReadings`](crate::ArpeggiatorReadings::transport_losses).
    pub transport_losses: SharedCounter<Losses>,
}

/// The settings and counts of a [`ClipPlayer`].
#[derive(Clone, Debug, Controls)]
pub struct ClipPlayerControls {
    /// The clip played.
    ///
    /// A node given [`with_modes`](ClipPlayer::with_modes) takes a clip made with the same:
    /// `clip.with_modes(modes)` ([`ClipTimeline::with_modes`]). A clip made for other modes
    /// plays rightly, but a jump in it reads it from its start, which in a long clip takes more
    /// calls; [`ClipTimeline::modes`] says what a clip was made for.
    ///
    /// Setting it allocates and frees, so do not do that on the audio thread.
    #[controls(skip)]
    pub clip: Setting<ClipTimeline>,
    /// The counts of the node.
    #[controls(skip)]
    pub readings: ClipPlayerReadings,
}

impl ClipPlayer {
    /// Creates a node that plays `clip` by what `transport` publishes, and its controls.
    ///
    /// See [`ClipPlayer`] for an example.
    #[must_use]
    pub fn new(
        transport: impl Into<TransportSource>,
        clip: ClipTimeline,
    ) -> (Self, ClipPlayerControls) {
        let (counters, notes) = NoteReadings::new();
        let (transport_losses, transport_count) = shared_counter();
        let readings = ClipPlayerReadings {
            notes,
            transport_losses: transport_count,
        };
        let node = Self {
            transport: transport.into(),
            clip: Setting::new(clip),
            tuning: Capacity::DEFAULT,
            modes: None,
            notes: NOTES,
            events: CLIP_EVENTS,
            counters,
            transport_losses,
        };
        let controls = ClipPlayerControls {
            clip: node.clip.clone(),
            readings,
        };
        (node, controls)
    }

    /// Returns the node reading its clips as a device of `modes` does: those of the instrument
    /// its output goes to ([`tutti_midi_effects::ClipPlayer::with_modes`], which also says which
    /// to give). Without this it is a General MIDI 2 device and nothing else.
    ///
    /// An instrument says its own modes, and an app passes them on: `VoiceConfig::modes()` of
    /// `tutti-voice-allocation`, for the synthesizers, the SoundFont and the CV instruments, and
    /// `SfzConfig::MODES` of `tutti-nodes-sfz`.
    ///
    /// The clip the node has is made for `modes` again, in this call. Make a clip set later
    /// with the same ([`ClipTimeline::with_modes`]).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::{ClipPlayer, ClipTimeline};
    /// use tutti_nodes_midi::tutti_general_midi::receiver::{InitializedMode, Modes};
    /// use tutti_nodes_midi::tutti_midi_effects::tutti_midi1::receiver::PedalsAndModes;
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
    /// // An SFZ instrument plays the output.
    /// let sfz = Modes::Own(InitializedMode::PLAIN, PedalsAndModes::Keep);
    /// let (node, controls) = ClipPlayer::new(&session, ClipTimeline::default());
    /// let node = node.with_modes(sfz);
    /// assert_eq!(controls.clip.get().modes(), sfz);
    /// controls.clip.set(ClipTimeline::default().with_modes(sfz));
    /// ```
    #[must_use]
    pub fn with_modes(mut self, modes: Modes) -> Self {
        self.modes = Some(modes);
        let clip = self.clip.get().with_modes(modes);
        self.clip.set(clip);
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
    /// use tutti_nodes_midi::{Capacity, ClipPlayer, ClipTimeline, Count};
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
    /// let (node, _controls) = ClipPlayer::new(&session, ClipTimeline::default());
    /// let room = Capacity::new(Count::new(2).unwrap(), Count::new(128).unwrap());
    /// let node = node.with_tuning(room);
    /// ```
    #[must_use]
    pub fn with_tuning(mut self, tuning: Capacity) -> Self {
        self.tuning = tuning;
        self
    }

    /// Returns the node keeping at most `notes` notes sounding, instead of [`NOTES`].
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::{ClipPlayer, ClipTimeline};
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
    /// let (node, _controls) = ClipPlayer::new(&session, ClipTimeline::default());
    /// let node = node.with_capacity(32);
    /// ```
    #[must_use]
    pub fn with_capacity(mut self, notes: usize) -> Self {
        self.notes = notes;
        self
    }

    /// Returns the node with room for `events` events in each largest block, instead of
    /// [`CLIP_EVENTS`].
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_nodes_midi::{ClipPlayer, ClipTimeline};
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
    /// let (node, _controls) = ClipPlayer::new(&session, ClipTimeline::default());
    /// let node = node.with_events(4096);
    /// ```
    #[must_use]
    pub fn with_events(mut self, events: u32) -> Self {
        self.events = events;
        self
    }
}

impl<F: Float> Node<F> for ClipPlayer {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let rate = FixedRate::new(self.events).unwrap_or(FixedRate::MAX);
        let mut ports = Declaration::new();
        let output = ports.event_output(RelativeRate::new(rate));
        let mut effect = tutti_midi_effects::ClipPlayer::new(self.notes);
        // The receiver is made with the default's room.
        if self.tuning != Capacity::DEFAULT {
            effect = effect.with_tuning(self.tuning);
        }
        if let Some(modes) = self.modes {
            effect = effect.with_modes(modes);
        }
        ports.set_final_call(final_call_rate(effect.max_releases()));
        let processor = ClipPlayerProcessor {
            output,
            effect,
            transport: SyncedTransport::new(&self.transport, self.transport_losses.clone(), cx)
                .map_err(PrepareError::failed)?,
            stopped: Box::new(stopped_transport(cx)),
            clip: self.clip.reader(cx),
            readings: self.counters.clone(),
            seen: Counts::default(),
        };
        Ok((ports, Box::new(processor)))
    }
}

struct ClipPlayerProcessor {
    output: EventOutput,
    effect: tutti_midi_effects::ClipPlayer,
    transport: SyncedTransport,
    /// What the effect reads while the transport is at another rate than the graph's.
    stopped: Box<Transport>,
    clip: PublishedValueReader<ClipTimeline>,
    readings: NoteCounters,
    seen: Counts,
}

impl<F: Float> Processor<F> for ClipPlayerProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let start = io.output_frame();
        let block = start..start + io.block_frames();
        let Self {
            output,
            effect,
            transport,
            stopped,
            clip,
            ..
        } = self;
        let idle = clip.read_new(start, |clip, new| {
            if new {
                effect.clip_replaced();
            }
            let clip = MidiClipConfig::new(clip.clone(), Beat::ZERO);
            transport.read(block.clone(), |transport| {
                let transport = transport.unwrap_or(stopped);
                let mut out = io.event_output(*output);
                for (span, transport) in transport.spans(block.clone()) {
                    effect.process(&clip, transport, span, write(&mut out, start));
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
