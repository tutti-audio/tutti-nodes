//! [`ClipControls`]: what a program does with a clip while it plays.

use core::fmt;
use std::sync::Arc;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU64};

use tutti_buffers::{ChannelMap, Float};
use tutti_graph_controls::{SetError, Setting};
use tutti_graph_node::{Readiness, Running, WorkError};
use tutti_graph_transport::TransportSource;
use tutti_param::Controls;
use tutti_rt_lock::Mutex;
use tutti_rt_metrics::{
    Counter, Gauge, SharedCounter, SharedCounterWriter, counter, gauge, shared_counter,
};
use tutti_rt_seqlock::{Generation, SeqLockReader};
use tutti_units::{Beat, Losses, SampleRate, Samples};

use crate::check::{
    CheckedConfig, PublishedConfig, check_config, check_cues, check_sound, is_clip_moved,
    prepare_config,
};
use crate::config::{ClipConfig, ClipFloat, ClipPitch, ClipSound, SoundKind};
use crate::error::ClipError;
use crate::node::Clip;
use crate::streamed::StreamState;
use crate::value::ClipAudio;

/// What the clip, its controls and its readiness share.
pub(crate) struct ClipControlsCell<F: Float> {
    /// The rate the clip was made for.
    pub(crate) session: SampleRate,
    /// The channels of the clip's output, fixed by its first sound.
    pub(crate) channels: ChannelMap,
    pub(crate) transport: TransportSource,
    pub(crate) published_configs: Setting<PublishedConfig<F>>,
    current_config: Mutex<CurrentConfig<F>>,
    /// The cues of the config in force, for the work.
    pub(crate) cues: Setting<Arc<[Beat]>>,
    pub(crate) stream_state: Arc<StreamState>,
    pub(crate) out_of_range: Counter<Samples>,
    pub(crate) other_rate: Counter<Samples>,
    pub(crate) not_loaded: Counter<Samples>,
    pub(crate) unprepared_starts: Counter<Losses>,
    pub(crate) transport_losses: (SharedCounterWriter<Losses>, SharedCounter<Losses>),
    /// Whether the clip has anything to get ready: not one whose sound is loaded and follows the
    /// speed, which is ready as it is.
    has_to_prepare: bool,
    /// The number of the config in force.
    config_version: AtomicU64,
    /// The request that the processor of the last `prepare` says it is ready for.
    pub(crate) ready_request: Mutex<Option<SeqLockReader<[u64; 3]>>>,
    /// Closed once that processor is gone.
    pub(crate) processor_alive: Gauge<u64>,
    /// Whether the node has had a processor.
    pub(crate) has_processor: AtomicBool,
}

/// What a clip is asked to be ready for: all that changes what it has to have. Whoever changes
/// one of these has asked anew.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ReadinessRequest {
    /// The revision of the song, which covers the changes that wait in it.
    pub(crate) revision: u64,
    pub(crate) config_version: u64,
    pub(crate) retry_count: u64,
}

impl ReadinessRequest {
    /// The words of no request: no song has the revision 0.
    pub(crate) const NONE: [u64; 3] = [0; 3];

    pub(crate) fn to_words(self) -> [u64; 3] {
        [self.revision, self.config_version, self.retry_count]
    }
}

/// The config in force and what its number was counted from.
struct CurrentConfig<F: Float> {
    sound: ClipSound<F>,
    config: ClipConfig,
    last_band_limit: Option<Arc<tutti_dsp_sample::BandLimit<F>>>,
    config_version: u64,
    audio_version: u64,
    placement_version: u64,
}

/// Why a sound and a config were not set.
type SetSoundError<F> = SetError<(ClipSound<F>, ClipConfig), ClipError>;

impl<F: ClipFloat> ClipControlsCell<F> {
    fn published_config(
        sound: &ClipSound<F>,
        config: &ClipConfig,
        checked: &CheckedConfig<F>,
        session: SampleRate,
        (number, content, place): (u64, u64, u64),
    ) -> PublishedConfig<F> {
        let audio = match &sound.kind {
            SoundKind::Loaded(audio) => Some(ClipAudio::clone(audio)),
            SoundKind::Streamed(..) => None,
        };
        PublishedConfig {
            config_version: number,
            audio_version: content,
            placement_version: place,
            clip: Some(prepare_config(config, checked, audio, session)),
        }
    }

    /// The sound and the config in force.
    pub(crate) fn sound_and_config(&self) -> (ClipSound<F>, ClipConfig) {
        let current = self.current_config.lock();
        (current.sound.clone(), current.config.clone())
    }

    /// Why the node that plays `current` cannot play `sound` and `config`.
    fn check_node_can_play(
        &self,
        current: &CurrentConfig<F>,
        sound: &ClipSound<F>,
        config: &ClipConfig,
    ) -> Result<(), ClipError> {
        let is_other_stream = (current.sound.is_streamed() || sound.is_streamed())
            && !current.sound.is_same_audio(sound);
        let is_other_pitch = match (current.config.pitch, config.pitch) {
            (ClipPitch::FollowsSpeed(_), ClipPitch::FollowsSpeed(_)) => false,
            #[cfg(feature = "fft")]
            (ClipPitch::Kept(a), ClipPitch::Kept(b)) => !a.builds_same_vocoder(&b),
            #[cfg(feature = "fft")]
            _ => true,
        };
        let is_wider = sound.channels().channels() != self.channels.channels();
        if is_wider || is_other_stream || is_other_pitch {
            return Err(ClipError::NeedsNewNode);
        }
        Ok(())
    }

    /// Whether `sound` and `config` differ from what is in force by the sound's name alone.
    /// Nothing that is heard changes then, so nothing is checked or published: a tempo that has
    /// changed since may no longer take the config in force, and a new name is no reason to
    /// refuse it.
    fn is_rename_alone(
        current: &CurrentConfig<F>,
        sound: &ClipSound<F>,
        config: &ClipConfig,
    ) -> bool {
        current.sound != *sound && current.sound.is_same_audio(sound) && current.config == *config
    }

    /// Checks `sound` and `config` and puts them in force.
    #[expect(
        clippy::result_large_err,
        reason = "what was not taken is given back, as `SendError` gives back its value"
    )]
    fn set_under_lock(
        &self,
        current: &mut CurrentConfig<F>,
        sound: ClipSound<F>,
        config: ClipConfig,
    ) -> Result<Generation, SetSoundError<F>> {
        if Self::is_rename_alone(current, &sound, &config) {
            self.stream_state.set_sound_name(sound.shared_name());
            current.sound = sound;
            return Ok(self.published_configs.generation());
        }
        let checked = match self.check_for_node(current, &sound, &config) {
            Ok(checked) => checked,
            Err(reason) => {
                return Err(SetError::RefusedByCheck {
                    value: (sound, config),
                    reason,
                });
            }
        };
        let is_other = !current.sound.is_same_audio(&sound)
            || current.config.layout != config.layout
            || current.config.pitch != config.pitch;
        current.audio_version += u64::from(is_other);
        current.placement_version += u64::from(is_clip_moved(&current.config, &config));
        current.config_version += 1;
        let numbers = (
            current.config_version,
            current.audio_version,
            current.placement_version,
        );
        let stored =
            ClipControlsCell::published_config(&sound, &config, &checked, self.session, numbers);
        current.last_band_limit = checked.band_limit;
        // Before the config, so that the work that reads the config has its cues.
        if current.config.cues != config.cues {
            self.cues.set(Arc::clone(&config.cues));
        }
        // Before the config, so that it is not ready from here on.
        self.config_version.store(current.config_version, Release);
        // For the errors of the work that reads it.
        self.stream_state.set_sound_name(sound.shared_name());
        current.sound = sound;
        current.config = config;
        Ok(self.published_configs.set(stored))
    }

    fn check_for_node(
        &self,
        current: &CurrentConfig<F>,
        sound: &ClipSound<F>,
        config: &ClipConfig,
    ) -> Result<CheckedConfig<F>, ClipError> {
        self.check_node_can_play(current, sound, config)?;
        // A sound that was not the clip's may have a rate or a capacity that no clip takes.
        check_sound(sound, self.session)?;
        let transport = self.transport.current();
        check_config(
            sound,
            config,
            self.session,
            &transport,
            current.last_band_limit.as_ref(),
        )
    }

    /// What is in force with what `to` changes of `from`.
    fn changed_sound_and_config(
        current: &CurrentConfig<F>,
        from: &(ClipSound<F>, ClipConfig),
        to: &(ClipSound<F>, ClipConfig),
    ) -> (ClipSound<F>, ClipConfig) {
        let is_other_audio = !from.0.is_same_audio(&to.0);
        // A new name is of the audio it was given with, not of one that was set beside it.
        let is_renamed = from.0 != to.0 && current.sound.is_same_audio(&to.0);
        let sound = if is_other_audio || is_renamed {
            &to.0
        } else {
            &current.sound
        };
        let mut config = current.config.clone();
        config.apply_changes(&from.1, &to.1);
        (sound.clone(), config)
    }

    pub(crate) fn is_ready(&self) -> bool {
        if !self.has_to_prepare {
            return true;
        }
        // Out of its graph, or with nothing to read for it, it will not be more ready: the graph
        // answers so too.
        let is_removed = self.has_processor.load(Acquire) && self.processor_alive.is_closed();
        if is_removed || self.stream_state.has_no_work() {
            return true;
        }
        // Silent under a transport at another rate, however long one waits.
        let transport = self.transport.current();
        if transport.sample_rate() != self.session {
            return true;
        }
        // A config that no block has taken: a clip that has failed says so only once it runs it.
        if !self
            .published_configs
            .running()
            .generation
            .has_reached(self.published_configs.generation())
        {
            return false;
        }
        // A clip that has failed has nothing left to wait for.
        if self.stream_state.is_failed() && !self.stream_state.is_retrying() {
            return true;
        }
        // A transport with no revision is not the whole song, and nothing is ready for it.
        let Some(revision) = transport.revision() else {
            return false;
        };
        let request = ReadinessRequest {
            revision: revision.get(),
            config_version: self.config_version.load(Acquire),
            retry_count: self.stream_state.retry_count(),
        };
        let ready_for = self
            .ready_request
            .lock()
            .as_ref()
            .and_then(SeqLockReader::read);
        ready_for == Some(request.to_words())
    }
}

/// Checks `sound` and `config` and makes what the parts of a clip share.
pub(crate) fn new_controls_cell<F: ClipFloat>(
    transport: TransportSource,
    sound: ClipSound<F>,
    config: ClipConfig,
) -> Result<Arc<ClipControlsCell<F>>, ClipError> {
    let now = transport.current();
    let session = now.sample_rate();
    check_sound(&sound, session)?;
    let checked = check_config(&sound, &config, session, &now, None)?;
    let stored = ClipControlsCell::published_config(&sound, &config, &checked, session, (0, 0, 0));
    let (_, out_of_range) = counter();
    let (_, other_rate) = counter();
    let (_, starved) = counter();
    let (_, late_primings) = counter();
    let (_, processor_alive) = gauge(0);
    let has_to_prepare = sound.is_streamed() || !matches!(config.pitch, ClipPitch::FollowsSpeed(_));
    let cues = Arc::clone(&config.cues);
    let stream_state: Arc<StreamState> = Arc::default();
    stream_state.set_sound_name(sound.shared_name());
    Ok(Arc::new(ClipControlsCell {
        session,
        channels: sound.channels(),
        transport,
        published_configs: Setting::new(stored),
        current_config: Mutex::new(CurrentConfig {
            sound,
            config,
            last_band_limit: checked.band_limit,
            config_version: 0,
            audio_version: 0,
            placement_version: 0,
        }),
        cues: Setting::new(cues),
        stream_state,
        out_of_range,
        other_rate,
        not_loaded: starved,
        unprepared_starts: late_primings,
        transport_losses: shared_counter(),
        has_to_prepare,
        config_version: AtomicU64::new(0),
        ready_request: Mutex::new(None),
        processor_alive,
        has_processor: AtomicBool::new(false),
    }))
}

/// Answers for a graph whether a clip can start where the song has moved to.
pub(crate) struct ClipReadiness<F: Float>(pub(crate) Arc<ClipControlsCell<F>>);

impl<F: ClipFloat> Readiness for ClipReadiness<F> {
    fn is_ready(&self) -> bool {
        self.0.is_ready()
    }
}

/// What a clip has been short of or has left out, since it was made.
///
/// The counts only grow, but for [`jump_targets_without_room`](Self::jump_targets_without_room).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ClipLosses {
    /// Frames put out that a sound not read in time can have changed: each silent one, and those
    /// within a fade's length of it. This is an upper bound, as some of them may sound as they
    /// would have.
    ///
    /// For a clip that keeps its pitch, the length after a missing frame is how far its time
    /// stretcher reads ahead and rings on: about 2,600 frames at the default settings. While its
    /// pages are late such a clip plays its source unstretched, and where that lasts longer than
    /// the loaded clip's would, those frames are counted too. A clip that keeps its pitch then
    /// plays on with other phases than one that was never late; that sounds the same and is not
    /// counted.
    ///
    /// A clip whose sound cannot be read counts nothing once it has failed and what it had has
    /// faded out, however long it stays silent: [`ClipControls::fault`] tells of that.
    pub not_loaded: Samples,
    /// Frames silent because the tempo gives a segment of the time map a speed the clip does not
    /// read at, or too few frames.
    pub out_of_range: Samples,
    /// Frames silent because the transport counts at another rate than the graph.
    pub other_rate: Samples,
    /// Starts of a clip that keeps its pitch that were not prepared in time, so that their first
    /// attack is soft.
    pub unprepared_starts: Losses,
    /// Changes of the transport that came after the clip had rendered their frame.
    pub transport: Losses,
    /// How many places playback can jump to (the loop's start, a queued jump and the
    /// [cues](ClipControls::set_cues)) there is no room to keep loaded, as of the last reading.
    pub jump_targets_without_room: usize,
}

/// The controls of a [`Clip`]: sets what it plays, and tells how it is doing.
///
/// A clip has no parameter cells, so [`params`](tutti_param::Controls::params) lists none: what
/// it plays is one [`ClipSound`] and one [`ClipConfig`].
///
/// Clones are of the same clip, and any of them can be used from any thread but the audio thread.
///
/// # Examples
///
/// ```
/// use tutti_buffers::AudioBuf;
/// use tutti_nodes_clip::tutti_timeline::Transport;
/// use tutti_nodes_clip::tutti_timeline::tutti_tempo::TempoMap;
/// use tutti_nodes_clip::{Clip, ClipConfig, TransportPublisher};
/// use tutti_units::{Beat, Bpm, Gain, SampleRate, Samples};
///
/// let transport = TransportPublisher::new(Transport::new(
///     TempoMap::constant(Bpm::new(120.0).unwrap()),
///     Default::default(),
///     SampleRate::HZ_48000,
///     Samples::new(512),
/// ));
/// let audio = AudioBuf::<f32>::from_mono(SampleRate::HZ_48000, &[0.5; 480]);
/// let (clip, controls) = Clip::new(&transport, audio, ClipConfig::new(Beat::ZERO))?;
///
/// let generation = controls.set(controls.config().with_gain(Gain::new(0.5)))?;
/// // The node is in no graph yet, so the change does not run.
/// assert!(!controls.running().generation.has_reached(generation));
/// # let _ = clip;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Controls)]
pub struct ClipControls<F: Float = f32> {
    #[controls(skip)]
    pub(crate) controls: Arc<ClipControlsCell<F>>,
}

impl<F: Float> Clone for ClipControls<F> {
    fn clone(&self) -> Self {
        Self {
            controls: Arc::clone(&self.controls),
        }
    }
}

impl<F: Float> fmt::Debug for ClipControls<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClipControls")
            .field("session", &self.controls.session)
            .field("channels", &self.controls.channels)
            .finish_non_exhaustive()
    }
}

impl<F: ClipFloat> ClipControls<F> {
    /// Gives the clip another config over the same sound, which it fades to, and returns its
    /// generation.
    ///
    /// [`running`](Self::running) reaches the generation once the clip plays it. A streamed clip
    /// reads what the new config needs at once, also while the song is stopped.
    ///
    /// The config is for the sound that the clip has now: another thread can have set another
    /// sound since [`config`](Self::config) was read. To change one field whatever was set
    /// meanwhile, give [`set_changes`](Self::set_changes) the same sound twice.
    ///
    /// # Errors
    ///
    /// Returns [`SetError::RefusedByCheck`] with the config and why, and changes nothing. The
    /// reason is [`ClipError::NeedsNewNode`] for a config that this node cannot play at all:
    /// another kind of pitch or another vocoder. Make a new [`Clip`] for it.
    #[expect(
        clippy::result_large_err,
        reason = "the config is given back, as `SendError` gives back its value"
    )]
    pub fn set(&self, config: ClipConfig) -> Result<Generation, SetError<ClipConfig, ClipError>> {
        let controls = &*self.controls;
        let mut current = controls.current_config.lock();
        let sound = current.sound.clone();
        controls
            .set_under_lock(&mut current, sound, config)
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

    /// Gives the clip another sound, with the config it is played by, in one step, which it fades
    /// to, and returns the generation.
    ///
    /// Another sound always comes with its config: the [`layout`](ClipConfig::layout), the
    /// [`cues`](ClipConfig::cues) and the fades are of the sound they were made for.
    ///
    /// # Errors
    ///
    /// Returns [`SetError::RefusedByCheck`] with both and why, and changes nothing. The reason is
    /// [`ClipError::NeedsNewNode`] for what this node cannot play at all: a sound with other
    /// channels, another streamed sound, another kind of pitch or another vocoder. Make a new
    /// [`Clip`] for it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::AudioBuf;
    /// use tutti_nodes_clip::tutti_timeline::Transport;
    /// use tutti_nodes_clip::tutti_timeline::tutti_tempo::TempoMap;
    /// use tutti_nodes_clip::{Clip, ClipConfig, TransportPublisher};
    /// use tutti_units::{Beat, Bpm, SampleRate, Samples};
    ///
    /// let transport = TransportPublisher::new(Transport::new(
    ///     TempoMap::constant(Bpm::new(120.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// ));
    /// let take = AudioBuf::<f32>::from_mono(SampleRate::HZ_48000, &[0.5; 480]);
    /// let (_clip, controls) = Clip::new(&transport, take, ClipConfig::new(Beat::ZERO))?;
    ///
    /// let retake = AudioBuf::<f32>::from_mono(SampleRate::HZ_48000, &[0.2; 960]);
    /// controls.set_sound(retake, controls.config())?;
    /// assert_eq!(controls.sound().frames(), Samples::new(960));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[expect(
        clippy::result_large_err,
        reason = "both are given back, as `SendError` gives back its value"
    )]
    pub fn set_sound(
        &self,
        sound: impl Into<ClipSound<F>>,
        config: ClipConfig,
    ) -> Result<Generation, SetError<(ClipSound<F>, ClipConfig), ClipError>> {
        let controls = &*self.controls;
        let sound = sound.into();
        controls.set_under_lock(&mut controls.current_config.lock(), sound, config)
    }

    /// Sets what `to` changes of `from`, and leaves the rest of what the clip has, in one step: a
    /// [`set`](Self::set) from another thread comes before or after all of it.
    ///
    /// The sound is taken from `to` if it is another one than that of `from`; one that differs in
    /// its [name](ClipSound::with_name) alone, only while the clip plays the audio of `to`, so that
    /// a new name does not bring back a sound that was set beside the changes. A new name that
    /// comes with no other change is taken whatever the tempo, also where the config in force
    /// would be refused if set now, and it is no new generation: the one set last is returned. So
    /// is it with [`set_sound`](Self::set_sound). Of the config, each
    /// field in which `to` differs from `from` is taken from `to`. It is for a program that
    /// describes its clips and changes them through their controls too: setting what the
    /// description changed keeps what was set beside it.
    ///
    /// This is the one way another sound comes without a config of its own: what `from` and `to`
    /// share of the config stays as the clip has it. So a trim set through the controls stays on
    /// a new sound of the same number of frames. A layout is for one length of sound: on a sound
    /// of another, longer ones that the trim would lie inside included, the change is refused
    /// with [`ClipError::Layout`].
    ///
    /// # Errors
    ///
    /// As [`set_sound`](Self::set_sound). The error gives back the sound and the config that were
    /// refused: those in force with the changes applied.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::AudioBuf;
    /// use tutti_nodes_clip::tutti_timeline::Transport;
    /// use tutti_nodes_clip::tutti_timeline::tutti_tempo::TempoMap;
    /// use tutti_nodes_clip::{Clip, ClipConfig, ClipSound, TransportPublisher};
    /// use tutti_units::{Beat, Bpm, Gain, SampleRate, Samples};
    ///
    /// let transport = TransportPublisher::new(Transport::new(
    ///     TempoMap::constant(Bpm::new(120.0).unwrap()),
    ///     Default::default(),
    ///     SampleRate::HZ_48000,
    ///     Samples::new(512),
    /// ));
    /// let take = AudioBuf::<f32>::from_mono(SampleRate::HZ_48000, &[0.5; 480]);
    /// let described = (ClipSound::from(take), ClipConfig::new(Beat::ZERO));
    /// let (_clip, controls) = Clip::new(&transport, described.0.clone(), described.1.clone())?;
    /// controls.set(controls.config().with_gain(Gain::new(0.5)))?;
    ///
    /// let mut later = described.clone();
    /// later.1.start = Beat::new(4.0);
    /// controls.set_changes(&described, &later)?;
    /// assert_eq!(controls.config().start, Beat::new(4.0));
    /// assert_eq!(controls.config().gain, Gain::new(0.5));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[expect(
        clippy::result_large_err,
        reason = "both are given back, as `SendError` gives back its value"
    )]
    pub fn set_changes(
        &self,
        from: &(ClipSound<F>, ClipConfig),
        to: &(ClipSound<F>, ClipConfig),
    ) -> Result<Generation, SetError<(ClipSound<F>, ClipConfig), ClipError>> {
        let controls = &*self.controls;
        let mut current = controls.current_config.lock();
        let (sound, config) = ClipControlsCell::changed_sound_and_config(&current, from, to);
        controls.set_under_lock(&mut current, sound, config)
    }

    /// Returns what [`set_changes`](Self::set_changes) would answer now, and changes nothing.
    ///
    /// # Errors
    ///
    /// As [`set_changes`](Self::set_changes). Only [`SetError::RefusedByCheck`] comes out of it.
    /// Where the reason is [`ClipError::NeedsNewNode`], a new clip made of the sound and the
    /// config given back keeps what was set beside the changes.
    #[expect(
        clippy::result_large_err,
        reason = "both are given back, as `SendError` gives back its value"
    )]
    pub fn check_changes(
        &self,
        from: &(ClipSound<F>, ClipConfig),
        to: &(ClipSound<F>, ClipConfig),
    ) -> Result<(), SetError<(ClipSound<F>, ClipConfig), ClipError>> {
        let controls = &*self.controls;
        let current = controls.current_config.lock();
        let (sound, config) = ClipControlsCell::changed_sound_and_config(&current, from, to);
        if ClipControlsCell::is_rename_alone(&current, &sound, &config) {
            return Ok(());
        }
        match controls.check_for_node(&current, &sound, &config) {
            Ok(_) => Ok(()),
            Err(reason) => Err(SetError::RefusedByCheck {
                value: (sound, config),
                reason,
            }),
        }
    }

    /// Returns whether [`set`](Self::set) would take `config`.
    ///
    /// # Errors
    ///
    /// Returns the [`ClipError`] that `set` would refuse it with.
    pub fn check(&self, config: &ClipConfig) -> Result<(), ClipError> {
        let controls = &*self.controls;
        let current = controls.current_config.lock();
        controls
            .check_for_node(&current, &current.sound, config)
            .map(|_| ())
    }

    /// Returns the config set last.
    ///
    /// Another thread can set another sound and config between this and [`sound`](Self::sound).
    /// To save a clip, or to say what it has to [`check_changes`](Self::check_changes) and
    /// [`set_changes`](Self::set_changes), read both at once with
    /// [`sound_and_config`](Self::sound_and_config).
    #[must_use]
    pub fn config(&self) -> ClipConfig {
        self.controls.current_config.lock().config.clone()
    }

    /// Returns the sound set last.
    ///
    /// To have it with the config that goes with it, read both at once with
    /// [`sound_and_config`](Self::sound_and_config), as [`config`](Self::config) says.
    #[must_use]
    pub fn sound(&self) -> ClipSound<F> {
        self.controls.current_config.lock().sound.clone()
    }

    /// Returns the sound and the config set last, both from one reading of the clip: what to save,
    /// and what to give [`check_changes`](Self::check_changes) and
    /// [`set_changes`](Self::set_changes) as what the clip has.
    #[must_use]
    pub fn sound_and_config(&self) -> (ClipSound<F>, ClipConfig) {
        self.controls.sound_and_config()
    }

    /// Returns the config the clip plays, by its generation, and the first frame it played it.
    #[must_use]
    pub fn running(&self) -> Running {
        self.controls.published_configs.running()
    }

    /// Sets the [`cues`](ClipConfig::cues) of the config, and nothing else of it: the beats that
    /// playback may jump to at any time, so that a streamed sound is kept loaded from each. It is
    /// no new generation.
    ///
    /// # Errors
    ///
    /// Returns [`ClipError::Cues`] for more than the sound's
    /// [capacity](crate::StreamCapacity::cues) has room for, and [`ClipError::Cue`] for a beat
    /// that is not finite.
    pub fn set_cues(&self, cues: &[Beat]) -> Result<(), ClipError> {
        let controls = &*self.controls;
        let mut current = controls.current_config.lock();
        check_cues(&current.sound, cues)?;
        current.config.cues = cues.into();
        controls.cues.set(Arc::clone(&current.config.cues));
        Ok(())
    }

    /// Returns the cues of the config set last.
    #[must_use]
    pub fn cues(&self) -> Arc<[Beat]> {
        Arc::clone(&self.controls.current_config.lock().config.cues)
    }

    /// Returns why the clip's source cannot be read, or `None` while it can.
    ///
    /// A clip that has failed plays what it had loaded, then silence, and costs the graph no work
    /// until [`retry`](Self::retry). One that failed before it had loaded anything is not called
    /// by the graph either.
    ///
    /// This, and not [`ClipLosses::not_loaded`](crate::ClipLosses::not_loaded), is what tells of
    /// the silence of a clip whose sound cannot be read: that count takes in the fade out of
    /// what the clip had, and nothing after it. A clip that is tried again, and works, counts as
    /// any other from then on.
    ///
    /// What the clip itself found wrong with its source is a
    /// [`ClipSourceError`](crate::ClipSourceError), which `get_ref().downcast_ref()` of the error
    /// gives; a source's own error is of the source's type.
    ///
    /// Its graph reports the same error once, as it happens, among the errors its `WorkQueue`
    /// gives, in an offline render too; this is the state now.
    #[must_use]
    pub fn fault(&self) -> Option<WorkError> {
        let stream = &self.controls.stream_state;
        (!stream.is_retrying()).then(|| stream.fault()).flatten()
    }

    /// Has a clip that failed open its source again. It does nothing to one that has not.
    pub fn retry(&self) {
        self.controls.stream_state.retry();
    }

    /// Returns what the clip has been short of.
    ///
    /// A clip that is silent because its sound cannot be read is not short of anything counted
    /// here once the fade out of what it had is over: ask [`fault`](Self::fault) too.
    #[must_use]
    pub fn losses(&self) -> ClipLosses {
        let controls = &*self.controls;
        ClipLosses {
            not_loaded: controls.not_loaded.get(),
            out_of_range: controls.out_of_range.get(),
            other_rate: controls.other_rate.get(),
            unprepared_starts: controls.unprepared_starts.get(),
            transport: controls.transport_losses.1.get(),
            jump_targets_without_room: controls
                .stream_state
                .jump_targets_without_room
                .load(Relaxed),
        }
    }

    /// Returns the bytes the clip holds of a streamed sound, as of the last reading, and 0 once
    /// its node and its work are gone.
    ///
    /// A loaded sound is the program's, which may share it between clips, and is not counted.
    #[must_use]
    pub fn memory_used(&self) -> usize {
        let stream = &self.controls.stream_state;
        if stream.has_no_work() {
            return 0;
        }
        stream.memory_bytes.load(Relaxed)
    }

    /// Returns whether the clip has what a play from where the song is, or is going, starts with,
    /// for the song and the config as they are now and for the last [`retry`](Self::retry).
    ///
    /// It is what the clip tells its graph, so a program in a graph asks the graph. It means that
    /// waiting longer changes nothing, the rule of [`Readiness::is_ready`]. The answer is about
    /// blocks that are rendered. A program that renders by hand goes on rendering while it waits:
    /// one that sends a change, waits and only then renders never sees ready a clip that has
    /// something to read or to prime.
    ///
    /// - A change of the song or of the config, and a retry, make it `false` from the call on,
    ///   until a block has seen that what the clip needs is read. Every command changes the song:
    ///   play, stop, seek, loop and tempo.
    /// - Once `true`, it stays `true` until the next of those, or until its node is prepared again.
    ///   A command coming due does not take it back, and neither does a loop's wrap the clip was
    ///   not primed for or a page that comes late. The last two are counted in
    ///   [`losses`](Self::losses).
    /// - `true` does not promise the samples of a clip that never waited: one that keeps its pitch,
    ///   and had an unprepared start or a late page, has other phases until it is primed anew, as
    ///   for a queued seek given its `VocoderSettings::lead`.
    /// - While the song plays, a streamed clip waits for one place a waiting command goes to: that
    ///   of the first queued command that starts the song or moves it while it plays, or, with
    ///   none, the start of the first queued loop. Places of later commands, and cues, are read
    ///   without being waited for. A clip that keeps its pitch primes for a queued move only
    ///   shortly before it. What is late is counted.
    /// - A loaded clip that follows the speed has nothing to read, and is always `true`.
    /// - A clip that has failed is `true`, as it will not be more so: [`fault`](Self::fault) says
    ///   why. So is one taken out of its graph, or whose work was dropped with its queue, as the
    ///   graph waits for neither.
    /// - Under a transport at another rate than the graph's, it is `true`: the clip is silent,
    ///   which [`losses`](Self::losses) counts in `other_rate`.
    /// - Under a transport with no revision, as one made from a zeroed host snapshot is, a clip
    ///   that has something to wait for and has not failed is `false`.
    ///
    /// A clip that keeps its pitch inside a loop too short to prime its vocoder for is ready too:
    /// it sounds, and goes on as it is.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.controls.is_ready()
    }

    /// Makes a second clip with the sound and the config of this one, cues included, which follows
    /// `transport`.
    /// Use it for an offline render beside the one that plays.
    ///
    /// # Errors
    ///
    /// Returns a [`ClipError`] as [`Clip::new`] does, such as for a transport at another rate.
    pub fn fork(
        &self,
        transport: impl Into<TransportSource>,
    ) -> Result<(Clip<F>, ClipControls<F>), ClipError> {
        let (sound, config) = self.controls.sound_and_config();
        Clip::new(transport, sound, config)
    }
}
