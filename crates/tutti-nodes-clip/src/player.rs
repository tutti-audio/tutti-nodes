//! [`Player`]: audio played from a trigger, off the transport.

use crate::error::ClipError;
use crate::value::ClipAudio;
use arc_lend::{Publisher, Reader};
use core::fmt;
use core::ops::Range;
use tutti_buffers::{ChannelCount, ChannelMap, Float, Planes, PlanesMut};
use tutti_dsp_interpolation::{Modulation, Offset};
use tutti_dsp_sample::{
    Direction, Interpolation, ReadRate, SampleLayout, SamplePoint, SampleReader,
};
use tutti_dsp_splice::{Entry, FADE_LENGTH, Splice};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, FixedRate, Io, Node, PrepareContext, PrepareError,
    Processor, RenderConfig,
};
use tutti_nodes_control::{Control, Ports};
use tutti_param::{Controls, Param};
use tutti_rt_metrics::{Gauge, GaugeWriter, gauge};
use tutti_rt_seqlock::Generation;
use tutti_units::{Frame, PlaybackRate, SampleRate, Samples};

/// The most frames read in one piece, and the length of an old side.
const PIECE: usize = FADE_LENGTH.get();

/// A trigger or release input at or above this is high.
const HIGH: f64 = 0.5;

/// What a [`Player`] plays: audio, and the layout it is read by.
///
/// A [`SampleLayout`] says which part of the audio is played, in which direction and whether it
/// loops. Every [loop mode](tutti_dsp_sample::LoopMode) is one a player can play, a loop until a
/// release included.
#[derive(Debug)]
pub struct PlayerValue<F: Float> {
    audio: ClipAudio<F>,
    layout: SampleLayout,
}

impl<F: Float> Clone for PlayerValue<F> {
    fn clone(&self) -> Self {
        Self {
            audio: self.audio.clone(),
            layout: self.layout,
        }
    }
}

impl<F: Float> PlayerValue<F> {
    /// Creates a value of `audio`, read by `layout`.
    ///
    /// See [`Player`](Player#examples).
    #[must_use]
    pub fn new(audio: ClipAudio<F>, layout: SampleLayout) -> Self {
        Self { audio, layout }
    }

    /// Returns the audio.
    #[must_use]
    pub fn audio(&self) -> &ClipAudio<F> {
        &self.audio
    }

    /// Returns the layout the audio is read by.
    #[must_use]
    pub fn layout(&self) -> SampleLayout {
        self.layout
    }
}

/// A [`PlayerValue`] as the node reads it.
struct Loaded<F: Float> {
    audio: ClipAudio<F>,
    /// A reader at the start of the region, which a trigger copies.
    start: SampleReader,
    /// A reader of the whole file in the direction of play: what the old side of an end is read
    /// by, so that an end of the region inside the file fades.
    whole: SampleReader,
}

struct Stored<F: Float> {
    generation: Generation,
    loaded: Option<Loaded<F>>,
}

/// A preview player: audio in memory, started by a signal and not by the song.
///
/// Use it to listen to a sample or a take. For audio on the timeline, use [`Clip`](crate::Clip).
///
/// Its [`PlayerHandle`] sets what it plays and how fast. Until a value is set it is silent.
///
/// # Examples
///
/// The trigger input goes high on frame 10, and the sample is heard from that frame on:
///
/// ```
/// use std::sync::Arc;
/// use tutti_buffers::{AudioBuf, ChannelMap};
/// use tutti_dsp_sample::SampleLayout;
/// use tutti_nodes_clip::{ClipAudio, Player, PlayerValue};
/// use tutti_units::SampleRate;
/// # use tutti_graph_node::testing::NodeRig;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
/// # use tutti_units::{Frame, Samples};
///
/// let config = RenderConfig::default();
/// let (mut player, mut handle) = Player::<f32>::new(&config, ChannelMap::MONO);
/// let take = Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.5f32; 100]));
/// let layout = SampleLayout::new(take.frames())?;
/// handle.set(PlayerValue::new(ClipAudio::Float(take), layout))?;
///
/// let mut rig = NodeRig::prepare(&mut player, config)?;
/// let [trigger, _release, _speed] = rig.declaration().audio_inputs().indices()?;
/// let [out] = rig.declaration().audio_outputs().indices()?;
/// rig.audio_input_mut(trigger).plane_mut(0)[10..].fill(1.0);
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(64), start)?;
///
/// assert_eq!(rig.audio_output(out).plane(0)[9..11], [0.0, 0.5]);
/// assert!(handle.is_playing());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio input 0 | the trigger, mono |
/// | audio input 1 | the release, mono |
/// | audio input 2 | the speed's control input, mono: octaves added to the speed |
/// | audio output 0 | the sound, with the channels given to [`new`](Self::new) |
///
/// # Latency and idle
///
/// The node has no latency. It rests once the sound has ended and its inputs are silent, and wakes
/// for a new speed or value.
///
/// # Trigger, release and speed
///
/// A frame of the trigger or the release at or above 0.5 is *high*. One below is low, and a NaN
/// keeps the state of the frame before. Both are low before the first frame.
///
/// On the frame the trigger rises the player starts at the start of the region, whatever it was
/// doing. On the frame the release rises, a
/// [`LoopMode::UntilRelease`](tutti_dsp_sample::LoopMode::UntilRelease) loop is let go.
///
/// The speed is the handle's [`PlaybackRate`], read once a block, and moved at every frame by the
/// control input, whose offset may take it outside the handle's range. The player adds up its own
/// position, so the speed can be changed at audio rate. It reads between frames with a cubic curve,
/// which does not band-limit.
///
/// # Jumps and the end
///
/// A retrigger, a [`set`](PlayerHandle::set) and the end of the region crossfade over 64 frames
/// (`tutti-dsp-splice`): the old sound goes on as a fading tail. A start on the sample's first
/// frame enters at full. A `set` stops what sounds, and the next trigger plays the new value. A
/// node removed from a graph fades as much as its last block has room for.
///
/// The player prepares no frames ahead of its inputs. After each block it reads the 64 that would
/// follow, as the old sound of a `set`, so it reads them twice.
pub struct Player<F: Float> {
    rate: SampleRate,
    channels: ChannelMap,
    speed: Param<PlaybackRate>,
    values: Publisher<Stored<F>>,
    applied: Gauge<Generation>,
    playing: Gauge<bool>,
}

impl<F: Float> fmt::Debug for Player<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Player")
            .field("rate", &self.rate)
            .field("channels", &self.channels)
            .finish_non_exhaustive()
    }
}

impl<F: Float> Player<F> {
    /// Creates a player at speed 1, and its handle.
    ///
    /// The node has an output of `channels` and is for a graph at the rate of `config`. See the
    /// [type's example](Player#examples).
    #[must_use]
    pub fn new(config: &RenderConfig, channels: ChannelMap) -> (Self, PlayerHandle<F>) {
        let speed = Param::new(PlaybackRate::NEUTRAL);
        let values = Publisher::new(Stored {
            generation: Generation::new(0),
            loaded: None,
        });
        // Each processor reopens the writers.
        let (_, applied) = gauge(Generation::new(0));
        let (_, playing) = gauge(false);
        let rate = config.sample_rate();
        let node = Self {
            rate,
            channels,
            speed: speed.clone(),
            values: values.clone(),
            applied: applied.clone(),
            playing: playing.clone(),
        };
        let handle = PlayerHandle {
            values,
            channels,
            rate,
            speed,
            issued: Generation::new(0),
            applied,
            playing,
        };
        (node, handle)
    }
}

/// Sets what a [`Player`] plays and how fast.
#[derive(Controls)]
pub struct PlayerHandle<F: Float> {
    #[controls(skip)]
    values: Publisher<Stored<F>>,
    #[controls(skip)]
    channels: ChannelMap,
    #[controls(skip)]
    rate: SampleRate,
    speed: Param<PlaybackRate>,
    #[controls(skip)]
    issued: Generation,
    #[controls(skip)]
    applied: Gauge<Generation>,
    #[controls(skip)]
    playing: Gauge<bool>,
}

impl<F: Float> fmt::Debug for PlayerHandle<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlayerHandle")
            .field("channels", &self.channels)
            .field("rate", &self.rate)
            .field("issued", &self.issued)
            .finish_non_exhaustive()
    }
}

impl<F: Float> PlayerHandle<F> {
    /// Sets the value the next trigger plays, and returns its [`Generation`].
    ///
    /// What sounds is stopped. [`applied`](Self::applied) reaches the returned number once the node
    /// has the value. It allocates, and frees the values the node no longer reads.
    ///
    /// # Errors
    ///
    /// Returns [`ClipError`] if the audio has another number of channels than the output, is at
    /// another sample rate than the graph's, or does not fit the layout. A refused value changes
    /// nothing.
    ///
    /// # Examples
    ///
    /// A mono value is refused by a stereo player:
    ///
    /// ```
    /// use std::sync::Arc;
    /// use tutti_buffers::{AudioBuf, ChannelMap};
    /// use tutti_dsp_sample::SampleLayout;
    /// use tutti_graph_node::RenderConfig;
    /// use tutti_nodes_clip::{ClipAudio, ClipError, Player, PlayerValue};
    /// use tutti_units::SampleRate;
    ///
    /// let (_player, mut handle) = Player::<f32>::new(&RenderConfig::default(), ChannelMap::STEREO);
    /// let mono = Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.5f32; 100]));
    /// let layout = SampleLayout::new(mono.frames())?;
    /// let refused = handle.set(PlayerValue::new(ClipAudio::Float(mono), layout));
    /// assert!(matches!(refused, Err(ClipError::Width { .. })));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn set(&mut self, value: PlayerValue<F>) -> Result<Generation, ClipError> {
        let PlayerValue { audio, layout } = value;
        let port = self.channels.channels();
        if audio.channels() != port {
            return Err(ClipError::Width {
                audio: audio.channels(),
                port,
            });
        }
        if audio.sample_rate() != self.rate {
            return Err(ClipError::Rate {
                audio: audio.sample_rate(),
                session: self.rate,
            });
        }
        let misfit = ClipError::Layout {
            layout: layout.frames(),
            audio: audio.frames(),
        };
        if layout.frames() != audio.frames() {
            return Err(misfit);
        }
        // The whole file is a layout wherever a part of it is, so this refuses nothing.
        let whole = SampleLayout::new(layout.frames())
            .and_then(|whole| whole.with_direction(layout.direction()))
            .map_err(|_| misfit)?;
        self.issued = Generation::new(self.issued.get().wrapping_add(1));
        self.values.publish(Stored {
            generation: self.issued,
            loaded: Some(Loaded {
                audio,
                start: SampleReader::new(layout),
                whole: SampleReader::new(whole),
            }),
        });
        Ok(self.issued)
    }

    /// Returns the speed: 1 is the recording's own, 2 twice as fast and an octave higher.
    ///
    /// Store a value in it from any thread. Clones share it.
    #[must_use]
    pub fn speed(&self) -> &Param<PlaybackRate> {
        &self.speed
    }

    /// Returns the generation of the value the node has.
    ///
    /// The value of a [`set`](Self::set) is applied once this
    /// [has reached](Generation::has_reached) what `set` returned.
    #[must_use]
    pub fn applied(&self) -> Generation {
        self.applied.get()
    }

    /// Returns `true` if a sound is playing, as of the end of the node's last block.
    ///
    /// A preview button can show it.
    ///
    /// - It is `false` before the first trigger, and after the node is prepared again or removed.
    /// - It is `true` from the block with a trigger in it. A retrigger leaves it `true`.
    /// - It is `false` from the block in which the sound ends, at the end of its region or of the
    ///   loop it was released from. The 64-frame fade that follows is not a sound playing.
    /// - A [`set`](Self::set) stops what sounds. So once [`applied`](Self::applied) has reached its
    ///   generation, this is `false` until a trigger starts the new value. Before that it speaks of
    ///   the value before. Read `applied` first: the node writes this before it.
    ///
    /// A sound that starts and ends within one block is never seen.
    #[must_use]
    pub fn is_playing(&self) -> bool {
        self.playing.get()
    }
}

impl<F: Float + SamplePoint<F>> Node<F> for Player<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let prepared = cx.config().sample_rate();
        if prepared != self.rate {
            return Err(PrepareError::failed(ClipError::PreparedRate {
                prepared,
                built: self.rate,
            }));
        }
        let writers = (self.applied.reopen(), self.playing.reopen());
        let (Some(applied), Some(mut playing)) = writers else {
            return Err(PrepareError::failed(ClipError::InUse));
        };
        playing.set(false);
        let mut ports = Ports::new();
        let trigger = ports.audio_input(ChannelMap::MONO);
        let release = ports.audio_input(ChannelMap::MONO);
        let speed = Control::declare(
            &mut ports,
            self.speed.clone(),
            Offset::Octaves,
            PlaybackRate::MIN..=PlaybackRate::MAX,
        );
        let output = ports.audio_output(self.channels);
        ports.set_final_call(FixedRate::ZERO);
        let mut values = cx.reader(&self.values);
        let value_seen = values.lend().seq();
        let channels = self.channels.channels();
        let buffer = || vec![F::ZERO; channels.count() * PIECE].into_boxed_slice();
        let processor = PlayerProcessor {
            trigger,
            release,
            speed,
            output,
            values,
            value_seen,
            sound: Sound {
                channels,
                reader: None,
                splice: Splice::new(channels),
                tail: 0,
                rate: ReadRate::NEUTRAL,
                offset: F::ZERO,
                side: buffer(),
                spliced: buffer(),
                ahead: buffer(),
            },
            trigger_high: false,
            release_high: false,
            applied,
            playing,
        };
        Ok(ports.finish(processor))
    }
}

/// What a player is playing, and the buffers it reads into. Every buffer is planar, at the
/// stride of the frames it is used at.
struct Sound<F: Float> {
    channels: ChannelCount,
    /// `None` while nothing plays.
    reader: Option<SampleReader>,
    splice: Splice<F>,
    /// The frames from the next one that a tail reaches.
    tail: usize,
    /// The cell's speed in this block, and the control input's offset on the last frame read.
    rate: ReadRate,
    offset: F,
    side: Box<[F]>,
    spliced: Box<[F]>,
    /// The frames that would follow the last block: the old side of a `set` and of a removal.
    ahead: Box<[F]>,
}

/// Reads `out` with `reader`, silence past its end; returns the frames that came from it.
fn read<F: Float + SamplePoint<F>>(
    audio: &ClipAudio<F>,
    reader: &mut SampleReader,
    rate: ReadRate,
    offsets: &[F],
    channels: ChannelCount,
    out: &mut [F],
) -> usize {
    let done = PlanesMut::new(out, channels).ok().and_then(|mut planes| {
        let modulation = Modulation {
            law: Offset::Octaves,
            frames: offsets,
        };
        audio
            .read(
                reader,
                Interpolation::CubicHermite,
                rate,
                modulation,
                &mut planes,
            )
            .ok()
    });
    // `set` checks the audio against the layout and the port, so no read is refused.
    done.map_or(0, |read| read.frames.get())
}

impl<F: Float + SamplePoint<F>> Sound<F> {
    /// Writes to `into` the [`PIECE`] frames `reader` goes on to give at the last speed.
    fn run_on(
        audio: &ClipAudio<F>,
        mut reader: SampleReader,
        rate: ReadRate,
        offset: F,
        channels: ChannelCount,
        into: &mut [F],
    ) {
        read(audio, &mut reader, rate, &[offset; PIECE], channels, into);
    }

    /// Hands `self.side`, [`PIECE`] frames, to the splice as an old side.
    fn join(&mut self, entry: Entry) {
        // The buffer is of the splice's width and of its length, which it refuses nothing of.
        if let Ok(old) = Planes::new(&self.side, self.channels) {
            let _ = self.splice.jump(old, entry);
        }
        self.tail = PIECE;
    }

    /// Starts again from the start of `loaded`, on the next frame.
    fn trigger(&mut self, loaded: &Loaded<F>) {
        match self.reader.take() {
            Some(reader) => Self::run_on(
                &loaded.audio,
                reader,
                self.rate,
                self.offset,
                self.channels,
                &mut self.side,
            ),
            None => self.side.fill(F::ZERO),
        }
        let start = loaded.start.clone();
        // Only the sample's own first frame has an attack that a fade would blunt.
        let forward = loaded.start.layout().direction() == Direction::Forward;
        self.join(if forward && start.position().get() == 0 {
            Entry::Full
        } else {
            Entry::Faded
        });
        self.reader = Some(start);
    }

    /// Passes `self.side`, `len` frames, through the splice into `out` from frame `at`.
    fn compose(&mut self, len: usize, at: usize, out: &mut PlanesMut<'_, F>) {
        let width = self.channels.count();
        let side = Planes::new(&self.side[..width * len], self.channels);
        let into = PlanesMut::new(&mut self.spliced[..width * len], self.channels);
        // Both are of the splice's width and of one length, which it refuses nothing of.
        if let (Ok(side), Ok(mut into)) = (side, into) {
            let _ = self.splice.compose(side, &mut into);
        }
        for c in 0..width {
            out.plane_mut(c)[at..at + len].copy_from_slice(&self.spliced[c * len..(c + 1) * len]);
        }
        self.tail = self.tail.saturating_sub(len);
    }

    /// Drops the reader: the old side reads on through the file from where it stopped.
    fn finish(&mut self, loaded: &Loaded<F>) {
        let Some(reader) = self.reader.take() else {
            return;
        };
        let mut whole = loaded.whole.clone();
        whole.locate(reader.position());
        Self::run_on(
            &loaded.audio,
            whole,
            self.rate,
            self.offset,
            self.channels,
            &mut self.side,
        );
        self.join(Entry::Faded);
    }

    /// Writes the frames `span` of `out`, no event among them.
    fn render(
        &mut self,
        loaded: Option<&Loaded<F>>,
        offsets: &[F],
        span: Range<usize>,
        out: &mut PlanesMut<'_, F>,
    ) {
        let width = self.channels.count();
        let mut at = span.start;
        while at < span.end {
            let len = PIECE.min(span.end - at);
            let side = &mut self.side[..width * len];
            let Some((loaded, reader)) = loaded.zip(self.reader.as_mut()) else {
                side.fill(F::ZERO);
                self.compose(len, at, out);
                at += len;
                continue;
            };
            let offsets = &offsets[at..at + len];
            let played = read(
                &loaded.audio,
                reader,
                self.rate,
                offsets,
                self.channels,
                side,
            );
            // A read shorter than asked for ends the sound, as the reader's end does: each turn
            // of this loop moves on or drops the reader, whatever a read answers.
            let over = reader.is_ended() || played < len;
            // The piece ends where the read does, so that the jump is there.
            if played < len {
                for c in 1..width {
                    side.copy_within(c * len..c * len + played, c * played);
                }
            }
            if let Some(&last) = offsets[..played].last() {
                self.offset = last;
            }
            if played > 0 {
                self.compose(played, at, out);
            }
            if over {
                self.finish(loaded);
            }
            at += played;
        }
    }
}

struct PlayerProcessor<F: Float> {
    trigger: AudioInput,
    release: AudioInput,
    speed: Control<PlaybackRate>,
    output: AudioOutput,
    values: Reader<Stored<F>>,
    value_seen: u64,
    sound: Sound<F>,
    trigger_high: bool,
    release_high: bool,
    applied: GaugeWriter<Generation>,
    playing: GaugeWriter<bool>,
}

/// Moves `high` to `level` and says whether it rose. A NaN leaves it.
fn rose<F: Float>(high: &mut bool, level: F) -> bool {
    let level: f64 = level.into();
    let was = *high;
    if !level.is_nan() {
        *high = level >= HIGH;
    }
    *high && !was
}

impl<F: Float + SamplePoint<F>> Processor<F> for PlayerProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let value = self.values.lend();
        if value.seq() != self.value_seen {
            self.value_seen = value.seq();
            // What sounds is of the value before: its frames ahead fade out.
            if self.sound.reader.take().is_some() {
                self.sound.side.copy_from_slice(&self.sound.ahead);
                self.sound.join(Entry::Faded);
            }
        }
        let loaded = value.loaded.as_ref();
        let generation = value.generation;
        let (inputs, mut outputs) = io.audio();
        let mut out = outputs.get_mut(self.output);
        let frames = out.frames().get();
        let trigger = inputs.get(self.trigger).plane(0);
        let release = inputs.get(self.release).plane(0);
        let offsets = self.speed.modulation(&inputs, 0..frames).frames;
        let sound = &mut self.sound;
        sound.rate = ReadRate::clamped(self.speed.value());
        let mut done = 0;
        for at in 0..frames {
            let start = rose(&mut self.trigger_high, trigger[at]);
            let let_go = rose(&mut self.release_high, release[at]);
            if !(start || let_go) {
                continue;
            }
            sound.render(loaded, offsets, done..at, &mut out);
            done = at;
            if let Some(loaded) = loaded.filter(|_| start) {
                sound.trigger(loaded);
            }
            if let Some(reader) = sound.reader.as_mut().filter(|_| let_go) {
                reader.release();
            }
        }
        sound.render(loaded, offsets, done..frames, &mut out);
        if let Some((loaded, reader)) = loaded.zip(sound.reader.as_ref()) {
            Sound::run_on(
                &loaded.audio,
                reader.clone(),
                sound.rate,
                sound.offset,
                sound.channels,
                &mut sound.ahead,
            );
        }
        // Before `applied`, so that a reader which sees the generation sees this block's.
        self.playing.set(sound.reader.is_some());
        self.applied.set(generation);
        let silent = inputs.is_silent(self.trigger) && inputs.is_silent(self.release);
        // Nothing sounds, no tail is left and the inputs are silent: nothing changes until an
        // input, the speed or the value does.
        if sound.reader.is_none() && sound.tail == 0 && silent {
            io.report_idle();
        }
    }

    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        self.playing.set(false);
        let mut out = io.audio_output(self.output);
        let frames = out.frames().get();
        let faded = frames.min(PIECE);
        let width = self.sound.channels.count();
        for c in 0..width {
            out.plane_mut(c).fill(F::ZERO);
        }
        for c in 0..width {
            let side = &mut self.sound.side[c * faded..(c + 1) * faded];
            if self.sound.reader.is_some() {
                side.copy_from_slice(&self.sound.ahead[c * PIECE..][..faded]);
            } else {
                side.fill(F::ZERO);
            }
        }
        self.sound.compose(faded, 0, &mut out);
        for c in 0..width {
            for (k, sample) in out.plane_mut(c)[..faded].iter_mut().enumerate() {
                *sample *= F::from_design((faded - k) as f64 / faded as f64);
            }
        }
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.values.lend().seq() != self.value_seen
    }
}
