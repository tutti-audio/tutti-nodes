//! [`ClipControls`]: what a program does with a clip while it plays.

use core::fmt;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::{Acquire, Relaxed};

use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::{Readiness, Running, WorkError};
use tutti_nodes_control::{SetError, Setting, TransportSource};
use tutti_param::Controls;
use tutti_rt_lock::Mutex;
use tutti_rt_metrics::{
    Counter, Gauge, SharedCounter, SharedCounterWriter, counter, gauge, shared_counter,
};
use tutti_rt_seqlock::Generation;
use tutti_units::{Beat, Losses, SampleRate, Samples};

use crate::check::{
    CheckedConfig, PublishedConfig, check_config, check_cues, is_clip_moved, prepare_config,
};
use crate::config::{ClipConfig, ClipFloat, ClipPitch, SoundKind};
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
    pub(crate) ready_locate_count: Gauge<u64>,
    /// Whether the node has had a processor.
    pub(crate) has_processor: AtomicBool,
}

/// The config in force and what its number was counted from.
struct CurrentConfig<F: Float> {
    config: ClipConfig<F>,
    last_band_limit: Option<Arc<tutti_dsp_sample::BandLimit<F>>>,
    config_version: u64,
    audio_version: u64,
    placement_version: u64,
}

impl<F: ClipFloat> ClipControlsCell<F> {
    fn published_config(
        config: &ClipConfig<F>,
        checked: &CheckedConfig<F>,
        session: SampleRate,
        (number, content, place): (u64, u64, u64),
    ) -> PublishedConfig<F> {
        let audio = match &config.sound.kind {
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

    pub(crate) fn config(&self) -> ClipConfig<F> {
        self.current_config.lock().config.clone()
    }

    /// Why `new` cannot be played by the node built for `old`.
    fn check_node_can_play(
        &self,
        old: &ClipConfig<F>,
        new: &ClipConfig<F>,
    ) -> Result<(), ClipError> {
        let sound = |config: &ClipConfig<F>| config.sound.clone();
        let is_other_stream =
            (old.sound.is_streamed() || new.sound.is_streamed()) && sound(old) != sound(new);
        let is_other_pitch = match (old.pitch, new.pitch) {
            (ClipPitch::FollowsSpeed(_), ClipPitch::FollowsSpeed(_)) => false,
            #[cfg(feature = "fft")]
            (ClipPitch::Kept(a), ClipPitch::Kept(b)) => !a.builds_same_vocoder(&b),
            #[cfg(feature = "fft")]
            _ => true,
        };
        let is_wider = new.sound.channels().channels() != self.channels.channels();
        if is_wider || is_other_stream || is_other_pitch {
            return Err(ClipError::NeedsNewNode);
        }
        Ok(())
    }

    /// Checks `config` and puts it in force.
    #[expect(
        clippy::result_large_err,
        reason = "the config is given back, as `SendError` gives back its value"
    )]
    fn set_under_lock(
        &self,
        current: &mut CurrentConfig<F>,
        config: ClipConfig<F>,
    ) -> Result<Generation, SetError<ClipConfig<F>, ClipError>> {
        let checked = match self.check_for_node(current, &config) {
            Ok(checked) => checked,
            Err(reason) => {
                return Err(SetError::RefusedByCheck {
                    value: config,
                    reason,
                });
            }
        };
        let old = &current.config;
        let is_other =
            old.sound != config.sound || old.layout != config.layout || old.pitch != config.pitch;
        current.audio_version += u64::from(is_other);
        current.placement_version += u64::from(is_clip_moved(&current.config, &config));
        current.config_version += 1;
        let numbers = (
            current.config_version,
            current.audio_version,
            current.placement_version,
        );
        let stored = ClipControlsCell::published_config(&config, &checked, self.session, numbers);
        current.last_band_limit = checked.band_limit;
        // Before the config, so that the work that reads the config has its cues.
        if current.config.cues != config.cues {
            self.cues.set(Arc::clone(&config.cues));
        }
        current.config = config;
        Ok(self.published_configs.set(stored))
    }

    fn check_for_node(
        &self,
        current: &CurrentConfig<F>,
        config: &ClipConfig<F>,
    ) -> Result<CheckedConfig<F>, ClipError> {
        self.check_node_can_play(&current.config, config)?;
        let transport = self.transport.current();
        check_config(
            config,
            self.session,
            &transport,
            current.last_band_limit.as_ref(),
        )
    }

    pub(crate) fn is_ready(&self) -> bool {
        // Out of its graph, or with nothing to read for it, it will not be more ready: the graph
        // answers so too.
        let is_removed = self.has_processor.load(Acquire) && self.ready_locate_count.is_closed();
        if is_removed || self.stream_state.has_no_work() {
            return true;
        }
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
        self.ready_locate_count.get() == self.transport.locates().get().wrapping_add(1)
    }
}

/// Checks `config` and makes what the parts of a clip share.
pub(crate) fn new_controls_cell<F: ClipFloat>(
    transport: TransportSource,
    config: ClipConfig<F>,
) -> Result<Arc<ClipControlsCell<F>>, ClipError> {
    let now = transport.current();
    let session = now.sample_rate();
    crate::check::check_sound(&config.sound, session)?;
    let checked = check_config(&config, session, &now, None)?;
    let stored = ClipControlsCell::published_config(&config, &checked, session, (0, 0, 0));
    let (_, out_of_range) = counter();
    let (_, other_rate) = counter();
    let (_, starved) = counter();
    let (_, late_primings) = counter();
    let (_, prepared) = gauge(0);
    let cues = Arc::clone(&config.cues);
    Ok(Arc::new(ClipControlsCell {
        session,
        channels: config.sound.channels(),
        transport,
        published_configs: Setting::new(stored),
        current_config: Mutex::new(CurrentConfig {
            config,
            last_band_limit: checked.band_limit,
            config_version: 0,
            audio_version: 0,
            placement_version: 0,
        }),
        cues: Setting::new(cues),
        stream_state: Arc::default(),
        out_of_range,
        other_rate,
        not_loaded: starved,
        unprepared_starts: late_primings,
        transport_losses: shared_counter(),
        ready_locate_count: prepared,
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
    /// Frames silent because a streamed sound had not been read yet.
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
/// it plays is one [`ClipConfig`].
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
/// let (clip, controls) = Clip::new(&transport, ClipConfig::new(audio, Beat::ZERO))?;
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
    /// Gives the clip another config, which it fades to, and returns its generation.
    ///
    /// [`running`](Self::running) reaches the generation once the clip plays it. A streamed clip
    /// reads what the new config needs at once, also while the song is stopped.
    ///
    /// # Errors
    ///
    /// Returns [`SetError::RefusedByCheck`] with the config and why, and changes nothing. The
    /// reason is [`ClipError::NeedsNewNode`] for a config that this node cannot play at all: a
    /// sound with other channels, another streamed sound, another kind of pitch or another vocoder.
    /// Make a new [`Clip`] for it.
    #[expect(
        clippy::result_large_err,
        reason = "the config is given back, as `SendError` gives back its value"
    )]
    pub fn set(
        &self,
        config: ClipConfig<F>,
    ) -> Result<Generation, SetError<ClipConfig<F>, ClipError>> {
        let controls = &*self.controls;
        controls.set_under_lock(&mut controls.current_config.lock(), config)
    }

    /// Sets what `to` changes of `from`, and leaves the rest of the config as it is, in one step:
    /// a [`set`](Self::set) from another thread comes before or after all of it. See
    /// [`ClipConfig::apply_changes`].
    ///
    /// # Errors
    ///
    /// As [`set`](Self::set). The error gives back the config that was refused: the one in force
    /// with the changes applied.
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
    /// let described = ClipConfig::new(audio, Beat::ZERO);
    /// let (_clip, controls) = Clip::new(&transport, described.clone())?;
    /// controls.set(controls.config().with_gain(Gain::new(0.5)))?;
    ///
    /// let mut later = described.clone();
    /// later.start = Beat::new(4.0);
    /// controls.set_changes(&described, &later)?;
    /// assert_eq!(controls.config().start, Beat::new(4.0));
    /// assert_eq!(controls.config().gain, Gain::new(0.5));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[expect(
        clippy::result_large_err,
        reason = "the config is given back, as `SendError` gives back its value"
    )]
    pub fn set_changes(
        &self,
        from: &ClipConfig<F>,
        to: &ClipConfig<F>,
    ) -> Result<Generation, SetError<ClipConfig<F>, ClipError>> {
        let controls = &*self.controls;
        let mut current = controls.current_config.lock();
        let mut config = current.config.clone();
        config.apply_changes(from, to);
        controls.set_under_lock(&mut current, config)
    }

    /// Returns whether [`set`](Self::set) would take `config`.
    ///
    /// # Errors
    ///
    /// Returns the [`ClipError`] that `set` would refuse it with.
    pub fn check(&self, config: &ClipConfig<F>) -> Result<(), ClipError> {
        let controls = &*self.controls;
        controls
            .check_for_node(&controls.current_config.lock(), config)
            .map(|_| ())
    }

    /// Returns the config set last.
    #[must_use]
    pub fn config(&self) -> ClipConfig<F> {
        self.controls.config()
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
        check_cues(&current.config.sound, cues)?;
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
    /// by the graph either, and counts no frame as not loaded.
    ///
    /// What the clip itself found wrong with its source is a
    /// [`ClipSourceError`](crate::ClipSourceError), which `get_ref().downcast_ref()` of the error
    /// gives; a source's own error is of the source's type.
    ///
    /// Its graph reports the same error once, as it happens, among the failures of the nodes' work;
    /// this is the state now, and also what an offline render has.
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

    /// Returns whether the clip has what a play from where the song is, or is going, starts with.
    ///
    /// It is what the clip tells its graph, so a program in a graph asks the graph. A clip that
    /// has failed is ready, as it will not be more so. So is one taken out of its graph, or whose
    /// work was dropped with its queue, as the graph waits for neither.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.controls.is_ready()
    }

    /// Makes a second clip with the config of this one, cues included, which follows `transport`.
    /// Use it for an offline render beside the one that plays.
    ///
    /// # Errors
    ///
    /// Returns a [`ClipError`] as [`Clip::new`] does, such as for a transport at another rate.
    pub fn fork(
        &self,
        transport: impl Into<TransportSource>,
    ) -> Result<(Clip<F>, ClipControls<F>), ClipError> {
        Clip::new(transport, self.config())
    }
}
