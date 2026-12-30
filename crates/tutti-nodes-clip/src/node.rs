//! [`Clip`]: the node.

use core::fmt;
use std::sync::Arc;

use arc_lend::Publisher;
#[cfg(feature = "fft")]
use std::time::Duration;
use tutti_buffers::Float;
use tutti_graph_node::{
    BackgroundWork, Declaration, FixedRate, Node, PrepareContext, PrepareError, Processor,
    Readiness, RenderMode,
};
#[cfg(feature = "fft")]
use tutti_graph_node::{Due, WorkContext, WorkError};
use tutti_graph_transport::{SyncedTransport, TransportSource};
use tutti_rt_metrics::gauge;
use tutti_rt_seqlock::SeqLockWriter;
use tutti_stream::{Feeder, ResampledSource};

use crate::check::LoadedAudio;
use crate::config::{ClipConfig, ClipFloat, ClipPitch, ClipSound, SoundKind};
use crate::controls::{ClipControls, ClipControlsCell, ClipReadiness, new_controls_cell};
use crate::error::ClipError;
use crate::frame_source::{AudioInMemory, AudioInPages, FrameSource};
use crate::processor::{
    ClipPlayback, ClipProcessor, ClipRenderer, DirectRenderer, ReadinessReport, SplicedOutput,
    WakeCondition,
};
use crate::streamed::{READ_MARGIN_FRAMES, StreamCapacity};
use crate::work::{ClipWork, ClipWorkParts};

/// A piece of audio placed on the timeline: loaded, or read from a source while it plays.
///
/// It plays a [`ClipSound`] as a [`ClipConfig`] says, and [`ClipControls`]
/// changes both while it does.
///
/// # Examples
///
/// A clip that starts a few frames into the song, here run alone, without a graph:
///
/// ```
/// use tutti_buffers::AudioBuf;
/// use tutti_nodes_clip::tutti_timeline::tutti_tempo::TempoMap;
/// use tutti_nodes_clip::tutti_timeline::{Playback, Transport};
/// use tutti_nodes_clip::{Clip, ClipConfig, TransportPublisher};
/// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
/// # use tutti_graph_node::testing::NodeRig;
/// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
///
/// let transport = Transport::new(
///     TempoMap::constant(Bpm::new(120.0).unwrap()),
///     Default::default(),
///     SampleRate::HZ_48000,
///     Samples::new(512),
/// )
/// .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })?;
/// let transport = TransportPublisher::new(transport);
///
/// let take = AudioBuf::<f32>::from_mono(SampleRate::HZ_48000, &[0.5; 100]);
/// // A beat is 24 000 frames at 120 BPM, so this clip starts on frame 6.
/// // Its sound is in memory: a streamed clip is silent until its work is served.
/// let (mut clip, controls) =
///     Clip::new(&transport, take, ClipConfig::new(Beat::new(0.00025)))?;
///
/// let mut rig = NodeRig::prepare(&mut clip, RenderConfig::default())?;
/// # let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// rig.run(Samples::new(16), start)?;
/// let [port] = rig.declaration().audio_outputs().indices()?;
/// assert_eq!(rig.audio_output(port).plane(0)[5..7], [0.0, 0.5]);
/// assert!(controls.is_ready());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Ports
///
/// | Port | Carries |
/// |---|---|
/// | audio output 0 | the clip, with the channels of its sound |
///
/// # Loaded and streamed
///
/// A [`ClipSound`] made from a buffer is in memory already, and must be at the
/// graph's sample rate.
///
/// One made with [`ClipSound::streamed`] is read while it plays, by the
/// node's [background work](tutti_graph_node::BackgroundWork), which the graph hands to whoever
/// runs it. It reads ahead of the playhead, keeps the loop's start, a queued jump and the
/// [cues](ClipControls::set_cues) loaded, and reads what a stopped song would play, so that the
/// clip is [ready](ClipControls::is_ready) for it. A frame that has not been read in time is
/// silent, and counted in [`ClipLosses::not_loaded`](crate::ClipLosses::not_loaded). In an offline
/// render the node reads for itself, and nothing is lost.
///
/// A source that fails or panics stops its clip alone: see [`ClipControls::fault`].
///
/// A [`TransportPublisher`](tutti_graph_transport::TransportPublisher) wakes the work when the song
/// moves. A transport that notifies nobody, such as a bare `Publisher` of
/// [`Transport`](tutti_timeline::Transport)s, leaves the work to see a change when it next looks:
/// stopped, up to five seconds after a seek, and until then the clip is not ready and a play
/// starts silent.
///
/// # Latency, tail and idle
///
/// The node has no latency. It rests once the fade is done and the transport is stopped, or plays
/// with the clip not about to sound: outside its window, or with its audio run out, under a time
/// map on the map's last segment. It wakes for a new transport or config, and in time for the clip
/// to sound again.
///
/// # What it plays
///
/// Which frame of the audio sounds depends only on the transport's position and the config. So a
/// seek, a loop, a late start and an export to a file need no special care, and the output does not
/// depend on where blocks are cut.
///
/// A clip sounds only while the transport plays, from the first frame at or after its start beat to
/// the one at or after its end. A start between two frames is the next one, so a clip at speed 1
/// reads its samples exactly.
///
/// Without a time map the clip plays at its own speed. A [`ClipMap`](crate::ClipMap) changes the
/// speed, and what happens to the pitch then is the config's [`ClipPitch`].
///
/// # Jumps
///
/// Nothing is cut hard. Where what plays changes at once, the old signal runs on for
/// [`CLIP_FADE`](crate::CLIP_FADE) frames as a fading tail, and the new one takes what the tail
/// leaves. That covers a stop, a start, a seek, a loop's wrap, a jump of the time map, an end of
/// the window or the region, a [`set`](ClipControls::set) and a change of the graph's latency.
///
/// A new sound that starts on the sample's first frame enters at full, so its attack is kept. The
/// node prepares 64 frames ahead, which is no latency, since the transport at those frames is
/// known. A node removed from a graph fades as much as its last block has room for.
///
/// # Under a plugin host
///
/// A clip follows a [`HostTransportWriter`](tutti_graph_transport::HostTransportWriter) too. A host
/// says nothing ahead, so a jump is known when it happens: a streamed clip is silent from there
/// until it has read the new place.
pub struct Clip<F: Float = f32> {
    controls: Arc<ClipControlsCell<F>>,
    /// The work of the last `prepare`, until the graph takes it.
    work: Option<Box<dyn BackgroundWork>>,
}

impl<F: Float> fmt::Debug for Clip<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Clip")
            .field("session", &self.controls.session)
            .field("channels", &self.controls.channels)
            .finish_non_exhaustive()
    }
}

impl<F: ClipFloat> Clip<F> {
    /// Creates a clip node that plays `sound` as `config` says, and its controls.
    ///
    /// The node follows `transport`: a
    /// [`TransportPublisher`](tutti_graph_transport::TransportPublisher) of the program's own, or
    /// the [`HostTransportWriter`](tutti_graph_transport::HostTransportWriter) of a plugin. The
    /// graph it goes into renders at the transport's sample rate.
    ///
    /// # Errors
    ///
    /// Returns a [`ClipError`] for a sound and a config that cannot be played.
    pub fn new(
        transport: impl Into<TransportSource>,
        sound: impl Into<ClipSound<F>>,
        config: ClipConfig,
    ) -> Result<(Self, ClipControls<F>), ClipError> {
        let controls = new_controls_cell(transport.into(), sound.into(), config)?;
        let node = Self {
            controls: Arc::clone(&controls),
            work: None,
        };
        Ok((node, ClipControls { controls }))
    }

    /// The declaration and the processor of a node that plays through `engine` what it reads
    /// from `material`.
    fn build<M, E>(
        &self,
        cx: &mut PrepareContext<'_>,
        clip_renderer: E,
        frame_source: M,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError>
    where
        M: FrameSource<F, Audio = LoadedAudio<F>>,
        E: ClipRenderer<F, M>,
    {
        let controls = &*self.controls;
        let in_use = || PrepareError::failed(ClipError::InUse);
        let out_of_range = controls.out_of_range.reopen().ok_or_else(in_use)?;
        let other_rate = controls.other_rate.reopen().ok_or_else(in_use)?;
        let processor_alive = controls.processor_alive.reopen().ok_or_else(in_use)?;
        // A processor that has not rendered is ready for nothing, whatever the one before was.
        let ready_request = SeqLockWriter::new();
        let ready_reader = ready_request.reader();
        let mut declaration = Declaration::new();
        let output = declaration.audio_output(controls.channels);
        declaration.set_final_call(FixedRate::ZERO);
        let losses = controls.transport_losses.0.clone();
        let transport = SyncedTransport::new(controls.transport.clone(), losses, cx)
            .map_err(PrepareError::failed)?;
        let mut published_configs = controls.published_configs.reader(cx);
        let (audio_version, placement_version) =
            published_configs.peek(|value| (value.audio_version, value.placement_version));
        let processor = ClipProcessor {
            published_configs,
            transport,
            playback: ClipPlayback {
                clip_renderer,
                output,
                frame_source,
                audio_version,
                placement_version,
                spliced_output: SplicedOutput::new(controls.channels.channels()),
                out_of_range,
                other_rate,
                readiness: ReadinessReport::new(ready_request, processor_alive),
                seen_retry_count: controls.stream_state.retry_count(),
                sleep: WakeCondition::UNTIL_PUBLICATION,
            },
        };
        *controls.ready_request.lock() = Some(ready_reader);
        controls
            .has_processor
            .store(true, std::sync::atomic::Ordering::Release);
        Ok((declaration, Box::new(processor)))
    }

    /// The pages of a streamed sound and the work that fills them, which the node keeps for
    /// itself in an offline render.
    fn new_pages_and_work(
        &mut self,
        cx: &mut PrepareContext<'_>,
        sound: &ClipSound<F>,
        config: &ClipConfig,
    ) -> Result<AudioInPages<F>, PrepareError> {
        let controls = &*self.controls;
        let SoundKind::Streamed(source, capacity) = &sound.kind else {
            unreachable!("the caller has matched a streamed sound");
        };
        let session = controls.session;
        let max_block = cx.config().max_block().get();
        let offline = cx.config().mode() == RenderMode::Offline;
        let read_range = widest_read_range(config.pitch);
        let layout = StreamBufferSizes::new(*capacity, session.get(), max_block, read_range);
        let source = ResampledSource::new(source.reopening_source(), session)
            .map_err(PrepareError::failed)?;
        let (feeder, pages) = Feeder::new(
            source,
            capacity.page,
            layout.playing_slots,
            layout.jump_target_slots,
        )
        .map_err(|error| PrepareError::failed(ClipError::from(error)))?;
        let in_use = || PrepareError::failed(ClipError::InUse);
        let starved = controls.not_loaded.reopen().ok_or_else(in_use)?;
        let (at, seen) = gauge(0);
        let needed = Publisher::new(None);
        let notifier = (!offline).then(|| cx.notifier());
        let error_reporter = offline.then(|| cx.error_reporter());
        let number = controls.stream_state.start_new_work(notifier.clone());
        let page = capacity.page.get();
        let width = controls.channels.channels().count();
        let work = Box::new(ClipWork::new(ClipWorkParts {
            feeder,
            transport: controls.transport.clone(),
            published_configs: controls.published_configs.reader(cx),
            cues: controls.cues.reader(cx),
            node_position: seen,
            readiness_spans: needed.clone(),
            stream_state: Arc::clone(&controls.stream_state),
            frames_not_loaded: controls.not_loaded.clone(),
            rate: session,
            lookahead_frames: layout.lookahead_frames,
            jump_margin_frames: capacity.jump_margin_frames(session.get()),
            page_bytes: page * width * size_of::<F>(),
            work_number: number,
            error_reporter,
        }));
        let kept = if offline {
            Some(work)
        } else {
            self.work = Some(work);
            None
        };
        Ok(AudioInPages {
            pages,
            node_position: at,
            page_frames: page,
            lookahead_frames: layout.lookahead_frames,
            not_loaded_counter: starved,
            work_notifier: notifier,
            stream_state: Arc::clone(&controls.stream_state),
            own_work: kept,
            readiness_spans: cx.reader(&needed),
        })
    }
}

/// How many pages a streamed clip has, and for how far ahead.
struct StreamBufferSizes {
    /// The output frames planned ahead.
    lookahead_frames: u64,
    playing_slots: std::num::NonZeroUsize,
    jump_target_slots: usize,
}

/// What a vocoder reads beside the clip's path, at the most.
#[cfg(feature = "fft")]
fn widest_read_range(pitch: ClipPitch) -> Option<crate::check::VocoderReadRange> {
    match pitch {
        ClipPitch::FollowsSpeed(_) => None,
        // With transients looked for, which a `set` may turn on.
        ClipPitch::Kept(settings) => Some(settings.read_range(true)),
    }
}

#[cfg(not(feature = "fft"))]
fn widest_read_range(_: ClipPitch) -> Option<crate::check::VocoderReadRange> {
    None
}

impl StreamBufferSizes {
    fn new(
        capacity: StreamCapacity,
        rate: f64,
        max_block: usize,
        read_range: Option<crate::check::VocoderReadRange>,
    ) -> Self {
        let vocoder_frames = read_range.map_or(0, |read_range| {
            let fastest = capacity.max_speed.get();
            let counts = read_range.frames_before(fastest) + read_range.frames_after(fastest);
            usize::try_from(counts >> 32).unwrap_or(usize::MAX)
        });
        // A vocoder's priming waits for its pages, so they are planned as far ahead as it takes.
        let priming_window = read_range.map_or(0, |read_range| {
            (read_range.priming_frames + max_block) as u64 + READ_MARGIN_FRAMES
        });
        // All of a block is read before it renders, so it is planned whole, with what a node
        // composes past it, whatever the lookahead says.
        let block_window = max_block as u64 + READ_MARGIN_FRAMES;
        let lookahead_frames = capacity
            .lookahead_frames(rate)
            .max(block_window)
            .max(priming_window);
        Self {
            lookahead_frames,
            playing_slots: capacity.playing_slot_count(lookahead_frames, vocoder_frames),
            jump_target_slots: capacity.jump_target_slot_count(rate, vocoder_frames),
        }
    }
}

/// The work of a clip that reads nothing and still has to get ready: it does nothing, and its
/// being asked notifies whoever waits for the graph's readiness to look again.
#[cfg(feature = "fft")]
struct ReadinessWakeWork;

#[cfg(feature = "fft")]
impl BackgroundWork for ReadinessWakeWork {
    fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
        Due::After {
            wait: Duration::from_secs(60),
            time_left: None,
        }
    }

    fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
        Ok(())
    }
}

impl<F: ClipFloat> Node<F> for Clip<F> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let prepared = cx.config().sample_rate();
        if prepared != self.controls.session {
            return Err(PrepareError::failed(ClipError::PreparedRate {
                prepared,
                built: self.controls.session,
            }));
        }
        self.work = None;
        // Offline, whoever renders is the one who waits.
        let (sound, config) = self.controls.sound_and_config();
        match (config.pitch, sound.is_streamed()) {
            (ClipPitch::FollowsSpeed(_), false) => {
                let loaded = AudioInMemory {
                    ready_notifier: None,
                };
                self.build(cx, DirectRenderer, loaded)
            }
            (ClipPitch::FollowsSpeed(_), true) => {
                let paged = self.new_pages_and_work(cx, &sound, &config)?;
                self.build(cx, DirectRenderer, paged)
            }
            #[cfg(feature = "fft")]
            (ClipPitch::Kept(settings), false) => {
                let clip_renderer = self.new_vocoder(cx, &settings)?;
                let is_offline = cx.config().mode() == RenderMode::Offline;
                // A graph notifies whoever waits for readiness after it has asked a node's work, so a
                // clip that has only its vocoder to prime has a work to be asked.
                let ready_notifier = (!is_offline).then(|| cx.notifier());
                if !is_offline {
                    self.work = Some(Box::new(ReadinessWakeWork));
                }
                self.build(cx, clip_renderer, AudioInMemory { ready_notifier })
            }
            #[cfg(feature = "fft")]
            (ClipPitch::Kept(settings), true) => {
                let clip_renderer = self.new_vocoder(cx, &settings)?;
                let paged = self.new_pages_and_work(cx, &sound, &config)?;
                self.build(cx, clip_renderer, paged)
            }
        }
    }

    fn take_work(&mut self) -> Option<Box<dyn BackgroundWork>> {
        self.work.take()
    }

    fn readiness(&self) -> Option<Box<dyn Readiness>> {
        Some(Box::new(ClipReadiness(Arc::clone(&self.controls))))
    }
}

#[cfg(feature = "fft")]
impl<F: ClipFloat> Clip<F> {
    fn new_vocoder(
        &self,
        cx: &mut PrepareContext<'_>,
        settings: &crate::settings::VocoderSettings,
    ) -> Result<crate::vocoded::VocoderRenderer<F>, PrepareError> {
        let Some(late) = self.controls.unprepared_starts.reopen() else {
            return Err(PrepareError::failed(ClipError::InUse));
        };
        Ok(crate::vocoded::VocoderRenderer::new(
            self.controls.channels.channels(),
            settings,
            cx.config().sample_rate(),
            hop_offset(cx.key().map(tutti_graph_node::NodeKey::get)),
            late,
        ))
    }
}

/// Where in its hop a node's vocoder does the work of a frame, from the node's key, so that the
/// vocoders of a graph do not all work in one block.
///
/// [`HopOffset::spread`](tutti_dsp_stft::HopOffset::spread) spreads numbers that count up. Keys may
/// count in larger steps, or be hashes, so their bits are mixed first: the fraction of the hop is
/// that of the key times the golden ratio.
#[cfg(feature = "fft")]
fn hop_offset(key: Option<u64>) -> tutti_dsp_stft::HopOffset {
    let mixed = key.unwrap_or(0).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    tutti_dsp_stft::HopOffset::spread(((mixed >> 32) as u32).reverse_bits())
}

#[cfg(all(test, feature = "fft"))]
mod tests {
    use super::hop_offset;
    use tutti_units::Samples;

    /// The most of 256 nodes whose work falls in one of 16 parts of a hop of 256 frames.
    fn largest_bucket_count(keys: impl Iterator<Item = u64>) -> usize {
        let mut parts = [0_usize; 16];
        for key in keys {
            let at = hop_offset(Some(key)).frames(Samples::new(256)).get();
            parts[at / 16] += 1;
        }
        parts.into_iter().max().unwrap_or(0)
    }

    #[test]
    fn keys_of_any_kind_spread_over_the_hop() {
        // An even spread puts 16 in each part. These are random keys, as hashes are.
        let mut hash = 0x1234_5678_u64;
        let random = std::iter::from_fn(move || {
            hash ^= hash << 13;
            hash ^= hash >> 7;
            hash ^= hash << 17;
            Some(hash)
        });
        for (kind, most) in [
            ("counting", largest_bucket_count(1..=256)),
            (
                "steps of 256",
                largest_bucket_count((1..=256).map(|key| key * 256)),
            ),
            (
                "steps of 512",
                largest_bucket_count((1..=256).map(|key| key * 512)),
            ),
            (
                "steps of 768",
                largest_bucket_count((1..=256).map(|key| key * 768)),
            ),
            (
                "high halves",
                largest_bucket_count((1..=256).map(|key| key << 32)),
            ),
            ("random", largest_bucket_count(random.take(256))),
        ] {
            assert!(most <= 32, "{kind}: {most} of 256 in one sixteenth");
        }
    }
}
