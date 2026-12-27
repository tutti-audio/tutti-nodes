//! [`ClipPlayer`].

use core::fmt;
use core::ops::Range;

use tutti_timeline::{Playback, Run, RunCursor, Transport};
use tutti_ump::Ump;
use tutti_units::{Frame, Losses};
use tutti_universal_sysex::tuning::Capacity;

use crate::chase::{Budget, Chase, Progress, waits_for_tunings};
use crate::clip::ClipTimeline;
use crate::reading::default_modes;
use tutti_general_midi::receiver::Modes;
use tutti_ump::sender::{Counts, Relay};

/// Plays a [`ClipTimeline`] under a transport: each event on the frame playback reaches its beat.
///
/// No specification says how a clip is played, so this follows the practice of audio workstations;
/// the messages are those of MIDI 1.0 and M2-104. Each event goes out on the frame
/// [`Transport::next_frame_at`] gives for its beat, as it is. A transport that loops plays the
/// loop's events again each lap.
///
/// Give [`process`](Self::process) the spans of frames in order, each with the clip and the
/// transport.
///
/// # Jumping
///
/// A seek, a loop wrap, or a clip in place of another ends every sounding note with its Note Off on
/// that frame, lifts the pedals, and *chases* the settings. A chase sends what the clip's events
/// before the new position tell a receiver, as if the clip had been played to there. Notes begun
/// before the position are not struck again, and their Note Offs are not sent. A play from the
/// middle of a clip chases the same way.
///
/// # What a chase sends
///
/// A General MIDI 2 MPE receiver reads the clip, in the modes the player is given
/// ([`with_modes`](Self::with_modes)). For each Group the player also keeps a record of what the
/// output was sent of it, and a chase sends what the record lacks, so what the output already has
/// does not go again. Each Group's is written as
/// [`chase_paced`](tutti_general_midi::mpe::Receiver::chase_paced) writes it: the System message,
/// the MPE zones, the roles and programs, the settings of each channel and of the device, and the
/// tunings. A clip of MIDI 1.0 messages is chased in MIDI 1.0.
///
/// A jump first lifts the pedals and switches the output has down. A setting the output was given
/// that the clip does not have at the new position goes back. A setting that an instrument keeps
/// and a General MIDI 2 receiver does not is not chased. A tuning program a clip has stored into
/// goes back to equal temperament: a table that an app put there is lost.
///
/// # What waits for the chase
///
/// Nothing of the clip plays until the settings of every Group are sent, but for the tuning
/// programs that no channel has selected (other than program 0 of bank 0). Those follow, after
/// each call's events.
///
/// A System Exclusive message of the clip, a tuning selection, and in the MIDI 1.0 Protocol a Data
/// Entry may depend on them. It waits until they are sent, and what comes after it in the clip
/// waits with it.
///
/// # A long chase
///
/// A long chase takes more than one call. Each call reads at most
/// [`CHASE_STEPS`](Self::CHASE_STEPS) steps: one for a message or event, 64 for one that completes
/// a System Exclusive message, none for a note. It writes 4 096 packets and the rest of the message
/// that reaches them.
///
/// A Group's chase reads the status at the checkpoint before the position, then the clip's events
/// since. Those are at most 1 024 steps, or one for each message of that status over all Groups,
/// whichever is more. In a clip made for other modes than the player's
/// ([`ClipTimeline::with_modes`]) it reads from the start.
///
/// So the chase is done in the call of the jump, and the notes of the new position are on their
/// frames, when three things hold: that status takes at most 2 000 messages, what is sent before
/// the notes is at most 4 096 packets, and the output takes it. A clip with no tunings is well
/// within that, unless it sets most of what there is on most of 256 channels.
///
/// What the output refuses of a chase is not lost: a later call sends it. The notes end and the
/// pedals lift on the frame of the jump. What the clip has from the new position on waits, and goes
/// out late on the frame the chase is done. A jump elsewhere before then drops what is still to be
/// sent, once the message part way sent is finished, and chases the new position. A loop that wraps
/// to the same position goes on where it was.
///
/// # Stopping
///
/// A stop drops what is still to be sent of a chase, ends every sounding note, lifts the pedals
/// and switches, and returns everything the output was sent to where a receiver of the player's
/// modes starts: the bend, the pressure and every controller the clip moved among it (MIDI 1.0
/// Detailed Specification, "Stop Message"). A large return, of many tuning programs, goes over
/// calls as a chase does, while the transport is stopped. A play after it sends what the first
/// play did.
///
/// What a cut chase had changed only on its way goes back too: a Rhythm Channel it had made a
/// Melody Channel, a parameter it had selected. A message part way sent is finished first.
///
/// What the output refuses then is sent by later calls while the transport is stopped. A play
/// before that chases anew.
///
/// # Refusals and cost
///
/// What the output refuses is counted. A refused Note Off is kept and sent again, and so is a
/// refused return of a controller while the transport is stopped.
///
/// [`process`](Self::process) takes a number of steps of the order of the clip's events in the
/// span. For a chase it reads [`CHASE_STEPS`](Self::CHASE_STEPS) steps and passes over at most 65
/// 536 events of other Groups, each Group's chase reading only its own. It writes 4 096 packets of
/// it and the rest of one message. It allocates nothing.
///
/// # Examples
///
/// A note on beat 0.5 goes out 12 000 frames after playback starts:
///
/// ```
/// use tutti_midi_effects::{ClipPlayer, ClipTimeline};
/// use tutti_midi_effects::tutti_midi_file::clip::Timeline;
/// # use tutti_ump::Ump;
/// # // A MIDI 1.0 Note On and Note Off of channel 1.
/// # let on = |key: u32| Ump::masked([0x2090_0064 | key << 8, 0, 0, 0]);
/// # let off = |key: u32| Ump::masked([0x2080_0040 | key << 8, 0, 0, 0]);
/// # use tutti_midi_effects::tutti_timeline::{Playback, Transport};
/// # use tutti_tempo::TempoMap;
/// # use tutti_units::{Losses, Beat, Bpm, Frame, SampleRate, Samples};
/// // `transport` plays at 120 beats a minute from beat 0, at 48 kHz.
/// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// # let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
/// # let transport = Transport::new(tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512))
/// #     .with_playback(playing)?;
///
/// let mut timeline = Timeline::default();
/// timeline.packets = vec![(Beat::new(0.5), on(60))];
/// let clip = ClipTimeline::try_from(&timeline)?;
/// let mut player = ClipPlayer::new(128);
/// let mut out = Vec::new();
/// player.process(&clip, &transport, Frame::ZERO..Frame::new(12_001), |at, packet| {
///     out.push((at.get(), packet));
///     true
/// });
/// assert_eq!(out, [(12_000, on(60))]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct ClipPlayer {
    sender: Relay,
    /// Where the transport jumps, span after span.
    jumps: RunCursor,
    chase: Chase,
    /// The next event of the clip.
    cursor: usize,
    /// Whether the cursor is at the transport's position.
    playing: bool,
    /// The losses of the chase's receiver already among `refused`.
    lost: u64,
    /// What a chase may still read in this call.
    budget: Budget,
    /// Whether what was last played is of the MIDI 1.0 Protocol.
    midi1: bool,
    refused: u64,
}

impl fmt::Debug for ClipPlayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClipPlayer")
            .field("cursor", &self.cursor)
            .field("playing", &self.playing)
            .field("chasing", &self.chase.progress())
            .field("counts", &self.counts())
            .finish_non_exhaustive()
    }
}

impl ClipPlayer {
    /// The most steps one [`process`](Self::process) reads for a chase.
    ///
    /// A step is one message of a checkpoint or one event of the clip since that is not a note's.
    /// One that completes a System Exclusive message counts 64.
    ///
    /// The work of one call for its chases is bounded by counts, whatever the machine: these
    /// 4 096 steps and the rest of the event that reaches them, at most 65 536 events of other
    /// Groups passed over, and 4 096 packets written and the rest of the message that reaches
    /// them.
    pub const CHASE_STEPS: usize = 4096;

    /// Returns a player that keeps at most `notes` notes sounding. It plays the events of every
    /// Group.
    ///
    /// Its chases are read by a receiver with room for one bank of 128 tuning programs
    /// ([`with_tuning`](Self::with_tuning)).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::ClipPlayer;
    ///
    /// let player = ClipPlayer::new(128);
    /// assert_eq!(player.counts(), Default::default());
    /// ```
    #[must_use]
    pub fn new(notes: usize) -> Self {
        Self {
            sender: Relay::new(notes),
            jumps: RunCursor::default(),
            chase: Chase::new(Capacity::DEFAULT, default_modes()),
            cursor: 0,
            playing: false,
            lost: 0,
            budget: Budget::default(),
            midi1: false,
            refused: 0,
        }
    }

    /// Returns the player reading its clip as a device of `modes` does. It allocates.
    ///
    /// Give the modes of the receiver the output goes to: a chase tells it what such a receiver
    /// keeps of the clip before the position. An instrument says its own, and an app passes that
    /// on: `VoiceConfig::modes()` of `tutti-voice-allocation`, for the synthesizers, the
    /// SoundFont and the CV instruments, and `SfzConfig::MODES` of `tutti-nodes-sfz`.
    /// Without this it is a General MIDI 2 device and nothing else ([`Modes::GeneralMidi`]), to
    /// which GM2 System On in a clip is a reset.
    ///
    /// | The instrument | Its modes |
    /// |---|---|
    /// | A General MIDI 2 synthesizer and nothing else | [`Modes::GeneralMidi`], the default |
    /// | One with its own settings, in General MIDI after a System On | [`Modes::OwnAndGeneralMidi`] |
    /// | One with its own settings and General MIDI's rules from the start | [`Modes::GeneralMidiWithOwnStart`] |
    /// | A sampler with no General MIDI, an SFZ instrument among them | [`Modes::Own`] |
    ///
    /// Give the same to the clips ([`ClipTimeline::with_modes`]), so that a jump in a long one
    /// does not read it from its start.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::{ClipPlayer, ClipTimeline};
    /// use tutti_midi_effects::tutti_general_midi::receiver::{InitializedMode, Modes};
    /// use tutti_midi_effects::tutti_midi1::receiver::PedalsAndModes;
    ///
    /// // An SFZ instrument plays the output: GM System On means nothing to it.
    /// let sfz = Modes::Own(InitializedMode::PLAIN, PedalsAndModes::Keep);
    /// let player = ClipPlayer::new(128).with_modes(sfz);
    /// let clip = ClipTimeline::default().with_modes(sfz);
    /// ```
    #[must_use]
    pub fn with_modes(mut self, modes: Modes) -> Self {
        self.chase = Chase::new(self.chase.made_with().0, modes);
        self
    }

    /// Returns the player with room in its chases for `tuning`'s tuning programs. It allocates.
    ///
    /// A tuning message or selection past that room is not chased, and is counted among the refused
    /// messages of [`counts`](Self::counts).
    ///
    /// # What the room costs
    ///
    /// Memory is 512 bytes a program for the receiver that reads and for each Group's record of
    /// what the output was sent, seventeen times over. A chase is written as it is read, so it
    /// takes no room of its own.
    ///
    /// Time: each chase of a Group looks at every program, and writes those the record lacks, over
    /// the calls (see "A long chase" on [`ClipPlayer`]).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::{Capacity, ClipPlayer, Count};
    ///
    /// let room = Capacity::new(Count::new(2).unwrap(), Count::new(128).unwrap());
    /// let player = ClipPlayer::new(128).with_tuning(room);
    /// ```
    #[must_use]
    pub fn with_tuning(mut self, tuning: Capacity) -> Self {
        self.chase = Chase::new(tuning, self.chase.made_with().1);
        self
    }

    /// Returns what was refused or dropped so far.
    ///
    /// These are the sender's counts, with the refused messages of a chase among
    /// `refused_messages`. A Note Off of a note that a seek ended is among `unmatched_note_offs`.
    #[must_use]
    pub fn counts(&self) -> Counts {
        let mut counts = self.sender.counts();
        counts.refused_messages += Losses::refused(self.refused);
        counts
    }

    /// Gives `emit` what ends every note sounding, and changes nothing.
    ///
    /// That is a Note Off for each, and what lifts the pedals the output was left with that keep
    /// notes sounding, whether the clip's events or a chase pressed them. The rules are those of
    /// [`Relay::for_each_release`](tutti_ump::sender::Relay::for_each_release).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::ClipPlayer;
    ///
    /// let mut ends = 0;
    /// ClipPlayer::new(128).for_each_release(|_| {
    ///     ends += 1;
    ///     true
    /// });
    /// assert_eq!(ends, 0); // nothing sounds
    /// ```
    pub fn for_each_release(&self, emit: impl FnMut(Ump) -> bool) {
        self.sender.for_each_release(emit);
    }

    /// Returns the most messages [`for_each_release`](Self::for_each_release) gives.
    #[must_use]
    pub fn max_releases(&self) -> usize {
        self.sender.max_releases()
    }

    /// Says that [`process`](Self::process) gets another clip from the next call on.
    ///
    /// That call ends the notes of the old clip and chases the new one.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::{ClipPlayer, ClipTimeline};
    /// use tutti_ump::Ump;
    /// # use tutti_midi_effects::tutti_timeline::{Playback, Transport};
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
    /// // `transport` plays at 120 beats a minute from beat 0, at 48 kHz.
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
    /// # let transport = Transport::new(tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512))
    /// #     .with_playback(playing)?;
    ///
    /// let clips = [ClipTimeline::default(), ClipTimeline::default()];
    /// let mut player = ClipPlayer::new(128);
    /// player.process(&clips[0], &transport, Frame::ZERO..Frame::new(64), |_, _: Ump| true);
    /// player.clip_replaced();
    /// player.process(&clips[1], &transport, Frame::new(64)..Frame::new(128), |_, _| true);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn clip_replaced(&mut self) {
        self.chase.forget();
        self.playing = false;
    }

    /// Returns whether nothing is to be sent until `transport` changes.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_midi_effects::ClipPlayer;
    /// # use tutti_midi_effects::tutti_timeline::{Playback, Transport};
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
    /// // `transport` plays at 120 beats a minute from beat 0, at 48 kHz.
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
    /// # let transport = Transport::new(tempo, Default::default(), SampleRate::HZ_48000, Samples::new(512))
    /// #     .with_playback(playing)?;
    ///
    /// assert!(!ClipPlayer::new(128).is_idle(&transport)); // it is playing
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn is_idle(&self, transport: &Transport) -> bool {
        matches!(transport.playback(), Playback::Stopped { .. })
            && !self.playing
            && self.sender.pending() == 0
            && self.chase.is_idle()
    }

    /// Gives `emit` what `clip` plays in the frames of `span` under `transport`, in order of frame.
    ///
    /// `emit` returns whether it took the packet.
    ///
    /// See [`ClipPlayer`] for an example.
    pub fn process(
        &mut self,
        clip: &ClipTimeline,
        transport: &Transport,
        span: Range<Frame>,
        mut emit: impl FnMut(Frame, Ump) -> bool,
    ) {
        let (start, end) = (span.start, span.end);
        self.budget = Budget::for_call(Self::CHASE_STEPS);
        self.sender.flush(|packet| emit(start, packet));
        if matches!(transport.playback(), Playback::Stopped { .. }) {
            self.playing = false;
            // What is part way sent is finished: nothing may cut a System Exclusive message.
            let sender = &mut self.sender;
            if !self.chase.finish_message(&mut |packet| {
                past_the_sender(sender, packet, |packet| emit(start, packet))
            }) {
                return;
            }
            self.end_notes(start, &mut emit);
            self.chase.go_back();
            self.catch_up(clip, true, start, &mut emit);
            self.count_losses();
            return;
        }
        // Nothing may cut a System Exclusive message, so the rest of one goes first.
        let sender = &mut self.sender;
        let finished = self.chase.finish_message(&mut |packet| {
            past_the_sender(sender, packet, |packet| emit(start, packet))
        });
        if !finished {
            return;
        }
        self.midi1 = clip.is_midi1();
        let mut jumps = self
            .jumps
            .runs(transport, span)
            .filter(Run::jumped)
            .map(|run| run.frames().start)
            .peekable();
        if !self.playing {
            // A jump on the first frame is where playback starts from.
            while jumps.next_if(|&at| at <= start).is_some() {}
            self.locate(clip, transport, start, &mut emit);
        } else if self.chase.progress() == Progress::Settings && jumps.peek() != Some(&start) {
            self.catch_up(clip, false, start, &mut emit);
        }
        let mut from = start;
        loop {
            let jump = jumps.next();
            let to = jump.map_or(end, |at| at.clamp(from, end));
            // What waits for the settings at the position is played once they are there.
            if self.chase.progress() != Progress::Settings {
                self.play(clip, transport, from..to, &mut emit);
            }
            if jump.is_none() {
                break;
            }
            self.locate(clip, transport, to, &mut emit);
            from = to;
        }
        // The tuning programs nothing has selected go after the block's events.
        if self.chase.progress() == Progress::Tunings && end > start {
            self.catch_up(clip, true, Frame::new(end.get() - 1), &mut emit);
        }
        self.count_losses();
    }

    /// Counts what the chase lost since the last call.
    fn count_losses(&mut self) {
        let lost = self.chase.losses();
        self.refused = self.refused.saturating_add(lost.saturating_sub(self.lost));
        self.lost = lost;
    }

    /// Goes on from where the transport is at `at`: ends the notes, and tells the output the
    /// status of the controllers there.
    fn locate(
        &mut self,
        clip: &ClipTimeline,
        transport: &Transport,
        at: Frame,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        self.end_notes(at, emit);
        let beat = transport.position_at(at).beat.get();
        // An event less than a frame behind the position is on this frame.
        let frame = transport
            .frames_per_beat_at(at)
            .map_or(0.0, |fpb| 1.0 / fpb.get());
        let after = beat - frame * (1.0 - 1e-6);
        self.cursor = clip.packets().partition_point(|e| e.0.get() <= after);
        self.playing = true;
        // A loop may wrap before the chase of where it starts is over: it goes on, and what it
        // has sent stays.
        self.chase.start(clip, self.cursor);
        self.catch_up(clip, false, at, emit);
    }

    /// Ends the notes sounding, on frame `at`.
    fn end_notes(&mut self, at: Frame, emit: &mut dyn FnMut(Frame, Ump) -> bool) {
        let chase = &mut self.chase;
        self.sender.end_notes(|packet| {
            let taken = emit(at, packet);
            if taken {
                chase.sent(packet);
            }
            taken
        });
    }

    /// Reads and sends on towards the status at the position, on frame `at`; the tuning
    /// programs nothing has selected only when `tunings`.
    fn catch_up(
        &mut self,
        clip: &ClipTimeline,
        tunings: bool,
        at: Frame,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        // The walk keeps the record of what it sends itself.
        let sender = &mut self.sender;
        self.chase
            .work(clip, self.midi1, tunings, &mut self.budget, &mut |packet| {
                past_the_sender(sender, packet, |packet| emit(at, packet))
            });
    }

    /// The events whose beats playback reaches in `span`.
    fn play(
        &mut self,
        clip: &ClipTimeline,
        transport: &Transport,
        span: Range<Frame>,
        emit: &mut dyn FnMut(Frame, Ump) -> bool,
    ) {
        if span.is_empty() {
            return;
        }
        let position = transport.position_at(span.start).beat;
        let tunings_to_come = self.chase.progress() == Progress::Tunings;
        while let Some(&(beat, packet)) = clip.packets().get(self.cursor) {
            if tunings_to_come && waits_for_tunings(packet) {
                break;
            }
            let at = if beat <= position {
                Some(span.start)
            } else {
                transport.next_frame_at(beat, span.start)
            };
            let Some(at) = at.filter(|&at| at < span.end) else {
                break;
            };
            self.cursor += 1;
            let chase = &mut self.chase;
            let _ = self.sender.send(packet, |packet| {
                let taken = emit(at, packet);
                if taken {
                    chase.sent(packet);
                }
                taken
            });
        }
        self.chase.played_to(clip, self.cursor);
    }
}

/// Sends a packet the sender does not read, and tells it of one the output took.
fn past_the_sender(sender: &mut Relay, packet: Ump, emit: impl FnOnce(Ump) -> bool) -> bool {
    let taken = emit(packet);
    if taken {
        sender.track(packet);
    }
    taken
}
