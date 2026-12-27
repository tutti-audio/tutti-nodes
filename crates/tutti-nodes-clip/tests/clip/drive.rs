//! The clip driven as the tests drive it: a value of the parts a test varies, given to a clip's
//! controls, and the reading work of a streamed clip run by hand, one step a call, so that a test
//! says what has been read when a block renders. Everything here is the crate's public API.

#[cfg(feature = "fft")]
use arc_lend::Collector;
use std::num::NonZeroUsize;
#[cfg(feature = "fft")]
use tutti_graph_node::NodeKey;
use std::sync::{Arc, Mutex};

use tutti_buffers::{AudioBuf, ChannelCount, ChannelMap, InterleavedMut, SignalSpec};
use tutti_dsp_sample::SampleLayout;
use tutti_graph_node::{
    BackgroundWork, Declaration, Due, Node, PrepareContext, PrepareError, Processor, Readiness,
    RenderConfig, WorkContext, WorkError,
};
use tutti_nodes_clip::tutti_nodes_stream::ClipSource;
#[cfg(feature = "fft")]
use tutti_nodes_clip::{Transients, VocoderSettings};
use tutti_nodes_clip::{
    Clip, ClipAudio, ClipConfig, ClipControls, ClipError, ClipFade, ClipInterpolation, ClipMap,
    ClipPitch, ClipSound, Generation, StreamCapacity, TransportSource,
};
use tutti_rt_notify::{Notifier, Notifiers};
use tutti_tempo::TempoMap;
use tutti_timeline::{Locates, Transport};
use tutti_units::{Beat, BeatDuration, Bpm, Frame, Gain, Losses, SampleRate, Samples};

/// The audio of a value for a streamed clip: that of its source.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Streamed;

/// What a test gives a clip: its audio or [`Streamed`], and the rest of its config.
#[derive(Clone, Debug)]
pub(crate) struct ClipValue<A = ClipAudio<f32>> {
    pub(crate) audio: A,
    pub(crate) layout: SampleLayout,
    pub(crate) start: Beat,
    pub(crate) length: Option<BeatDuration>,
    pub(crate) gain: Gain,
    pub(crate) fade_in: Option<ClipFade>,
    pub(crate) fade_out: Option<ClipFade>,
    pub(crate) map: Option<ClipMap>,
    pub(crate) interpolation: ClipInterpolation,
    #[cfg(feature = "fft")]
    pub(crate) transients: Option<Transients>,
}

impl ClipValue<Streamed> {
    pub(crate) fn streamed(layout: SampleLayout, start: Beat) -> Self {
        Self::new(Streamed, layout, start)
    }
}

impl<A> ClipValue<A> {
    pub(crate) fn new(audio: A, layout: SampleLayout, start: Beat) -> Self {
        Self {
            audio,
            layout,
            start,
            length: None,
            gain: Gain::UNITY,
            fade_in: None,
            fade_out: None,
            map: None,
            interpolation: ClipInterpolation::default(),
            #[cfg(feature = "fft")]
            transients: None,
        }
    }

    pub(crate) fn with_length(mut self, length: BeatDuration) -> Self {
        self.length = Some(length);
        self
    }

    pub(crate) fn with_gain(mut self, gain: Gain) -> Self {
        self.gain = gain;
        self
    }

    pub(crate) fn with_fade_in(mut self, fade: ClipFade) -> Self {
        self.fade_in = Some(fade);
        self
    }

    pub(crate) fn with_fade_out(mut self, fade: ClipFade) -> Self {
        self.fade_out = Some(fade);
        self
    }

    pub(crate) fn with_map(mut self, map: impl Into<ClipMap>) -> Self {
        self.map = Some(map.into());
        self
    }

    pub(crate) fn with_interpolation(mut self, interpolation: ClipInterpolation) -> Self {
        self.interpolation = interpolation;
        self
    }

    #[cfg(feature = "fft")]
    pub(crate) fn with_transients(mut self, transients: Transients) -> Self {
        self.transients = Some(transients);
        self
    }
}

/// How a clip's pitch goes, which a test names once.
#[derive(Clone, Copy)]
pub(crate) enum Built {
    Direct,
    #[cfg(feature = "fft")]
    Kept(VocoderSettings),
}

/// What gives the sound of a value's audio.
pub(crate) trait Audio {
    fn sound(&self, stream: Option<&ClipSound>) -> ClipSound;
}

impl Audio for ClipAudio<f32> {
    fn sound(&self, _: Option<&ClipSound>) -> ClipSound {
        self.clone().into()
    }
}

impl Audio for Streamed {
    fn sound(&self, stream: Option<&ClipSound>) -> ClipSound {
        stream.expect("a streamed clip").clone()
    }
}

/// A count of frames or events, as a test reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Lost {
    pub(crate) lost: u64,
}

#[derive(Clone)]
pub(crate) struct Count {
    controls: ClipControls,
    of: fn(&ClipControls) -> u64,
}

impl Count {
    pub(crate) fn get(&self) -> Lost {
        Lost {
            lost: (self.of)(&self.controls),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Readings {
    pub(crate) missing: Count,
    pub(crate) out_of_range: Count,
    pub(crate) other_rate: Count,
    pub(crate) late_primings: Count,
}

impl Readings {
    fn new(controls: &ClipControls) -> Self {
        let count = |of: fn(&ClipControls) -> u64| Count {
            controls: controls.clone(),
            of,
        };
        Self {
            missing: count(|c| c.losses().starved.get() as u64),
            out_of_range: count(|c| c.losses().out_of_range.get() as u64),
            other_rate: count(|c| c.losses().other_rate.get() as u64),
            late_primings: count(|c| {
                let late: Losses = c.losses().late_primings;
                late.lost
            }),
        }
    }
}

/// The controls of a clip that takes [`ClipValue`]s.
#[derive(Clone)]
pub(crate) struct ClipHandle<A = ClipAudio<f32>> {
    pub(crate) controls: ClipControls,
    pub(crate) readings: Readings,
    transport: TransportSource,
    stream: Option<ClipSound>,
    built: Built,
    channels: ChannelMap,
    /// The frames of a page of a streamed clip, 0 for another.
    page: usize,
    audio: std::marker::PhantomData<A>,
}

pub(crate) type StreamedClipHandle = ClipHandle<Streamed>;

impl<A: Audio + Clone> ClipHandle<A> {
    pub(crate) fn config(&self, value: &ClipValue<A>) -> ClipConfig {
        let mut config = ClipConfig::new(value.audio.sound(self.stream.as_ref()), value.start)
            .with_layout(value.layout)
            .with_gain(value.gain);
        config.length = value.length;
        config.fade_in = value.fade_in;
        config.fade_out = value.fade_out;
        config.map.clone_from(&value.map);
        config.pitch = match self.built {
            Built::Direct => ClipPitch::FollowsSpeed(value.interpolation),
            #[cfg(feature = "fft")]
            Built::Kept(settings) => ClipPitch::Kept(match value.transients {
                Some(transients) => settings.with_transients(transients),
                None => settings,
            }),
        };
        config
    }

    pub(crate) fn set(&self, value: ClipValue<A>) -> Result<Generation, ClipError> {
        self.controls
            .set(self.config(&value))
            .map_err(|error| match error {
                tutti_nodes_control::SetError::Refused { reason, .. } => reason,
                other => panic!("{other}"),
            })
    }

    pub(crate) fn check(&self, value: ClipValue<A>) -> Result<ClipValue<A>, ClipError> {
        self.controls.check(&self.config(&value))?;
        Ok(value)
    }

    #[track_caller]
    pub(crate) fn set_checked(&self, value: ClipValue<A>) -> Generation {
        self.set(value).expect("a checked value")
    }

    /// The generation the node plays.
    pub(crate) fn applied(&self) -> Generation {
        self.controls.running().generation
    }

    /// The locate the node is ready for.
    pub(crate) fn prepared(&self) -> Option<Locates> {
        self.controls.is_ready().then(|| self.transport.locates())
    }

    pub(crate) fn set_cues(&self, cues: &[Beat]) -> Result<(), ClipError> {
        self.controls.set_cues(cues)
    }

    pub(crate) fn places_refused(&self) -> usize {
        self.controls.losses().places_refused
    }

    pub(crate) fn channels(&self) -> ChannelMap {
        self.channels
    }
}

/// A transport of nothing, to make a clip that has not been given a value yet.
fn silent_config(sound: ClipSound, pitch: ClipPitch) -> ClipConfig {
    ClipConfig::new(sound, Beat::new(1e9))
        .with_length(BeatDuration::new(1e-3))
        .with_pitch(pitch)
}

fn pitch_of(built: Built) -> ClipPitch {
    match built {
        Built::Direct => ClipPitch::default(),
        #[cfg(feature = "fft")]
        Built::Kept(settings) => ClipPitch::Kept(settings),
    }
}

/// A clip over memory that is silent until its first value.
pub(crate) fn memory_clip(
    channels: ChannelMap,
    transport: impl Into<TransportSource>,
    built: Built,
) -> (Clip, ClipHandle) {
    let transport = transport.into();
    let rate = transport.current().sample_rate();
    let silence = vec![0.0f32; channels.channels().count()];
    let planes = tutti_buffers::Planes::new(&silence, channels.channels()).unwrap();
    let audio = AudioBuf::from_planes(rate, planes);
    let config = silent_config(audio.into(), pitch_of(built));
    let (clip, controls) = Clip::new(transport.clone(), config).unwrap();
    let handle = ClipHandle {
        readings: Readings::new(&controls),
        controls,
        transport,
        stream: None,
        built,
        channels,
        page: 0,
        audio: std::marker::PhantomData,
    };
    (clip, handle)
}

/// A source that a test keeps, so that the clip that reopens it reads the same one.
struct Kept<S>(Arc<Mutex<S>>);

impl<S> Kept<S> {
    fn source(&self) -> std::sync::MutexGuard<'_, S> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl<S: ClipSource<f32>> ClipSource<f32> for Kept<S> {
    type Error = S::Error;

    fn spec(&self) -> SignalSpec {
        self.source().spec()
    }

    fn frames(&self) -> Samples {
        self.source().frames()
    }

    fn position(&self) -> Frame {
        self.source().position()
    }

    fn seek(&mut self, frame: Frame) -> Result<(), S::Error> {
        self.source().seek(frame)
    }

    fn read(&mut self, out: InterleavedMut<'_, f32>) -> Result<Samples, S::Error> {
        self.source().read(out)
    }
}

type Work = Arc<Mutex<Option<Box<dyn BackgroundWork>>>>;

/// A streamed clip node whose work goes to the test's [`ClipFeeder`].
pub(crate) struct StreamedNode {
    clip: Clip,
    work: Work,
}

impl Node<f32> for StreamedNode {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let prepared = self.clip.prepare(cx)?;
        *self.work.lock().unwrap() = Node::<f32>::take_work(&mut self.clip);
        Ok(prepared)
    }

    fn readiness(&self) -> Option<Box<dyn Readiness>> {
        Node::<f32>::readiness(&self.clip)
    }
}

/// What a step of the reading did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Filled {
    /// A page was read, or there is more to do at once.
    Read {},
    /// The node has to give a page back first.
    Waiting {},
    /// All that is wanted has been sent.
    Ready {},
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FeedError {
    /// The node is gone.
    Detached,
    /// The clip has failed.
    Faulted,
}

/// The reading of a streamed clip, run by hand.
pub(crate) struct ClipFeeder {
    work: Work,
    controls: ClipControls,
    notifier: Notifier,
    rendered: Frame,
    page_bytes: usize,
}

impl ClipFeeder {
    pub(crate) fn fill(&mut self) -> Result<Filled, FeedError> {
        let mut work = self.work.lock().unwrap();
        let work = work.as_mut().expect("a node that has been prepared");
        let mut cx = WorkContext::new(self.rendered, &self.notifier);
        let failed = self.controls.fault().is_some();
        if work.step(&mut cx).is_err() || failed {
            return Err(FeedError::Faulted);
        }
        Ok(match work.due(&mut cx) {
            Due::Done => return Err(FeedError::Detached),
            Due::Now { .. } => Filled::Read {},
            Due::After { wait, .. } if wait.as_millis() <= 10 => Filled::Waiting {},
            Due::After { .. } => Filled::Ready {},
        })
    }

    /// Whether the work asks to be run at once.
    pub(crate) fn is_due(&mut self) -> bool {
        let mut work = self.work.lock().unwrap();
        let work = work.as_mut().expect("a node that has been prepared");
        let mut cx = WorkContext::new(self.rendered, &self.notifier);
        matches!(work.due(&mut cx), Due::Now { .. })
    }

    pub(crate) fn advance_to(&mut self, frame: Frame) {
        self.rendered = frame;
    }

    pub(crate) fn fault(&self) -> Option<WorkError> {
        self.controls.fault()
    }

    pub(crate) fn retry(&self) {
        self.controls.retry();
    }

    /// The page buffers alive.
    pub(crate) fn buffers(&self) -> usize {
        self.controls.memory_used() / self.page_bytes
    }
}

/// A streamed clip over `source` that is silent until its first value.
pub(crate) fn streamed_clip<S>(
    channels: ChannelMap,
    transport: impl Into<TransportSource>,
    source: S,
    capacity: StreamCapacity,
    built: Built,
) -> Result<(StreamedNode, StreamedClipHandle, ClipFeeder), ClipError>
where
    S: ClipSource<f32> + Send + 'static,
    S::Error: Send + Sync,
{
    let kept = Arc::new(Mutex::new(source));
    let sound = ClipSound::streamed(move || {
        Ok::<_, std::convert::Infallible>(Kept(Arc::clone(&kept)))
    })
    .unwrap_or_else(|never| match never {})
    .with_capacity(capacity);
    assert_eq!(
        sound.channels().channels(),
        channels.channels(),
        "a clip has the channels of its sound"
    );
    let transport = transport.into();
    let config = silent_config(sound.clone(), pitch_of(built));
    let (clip, controls) = Clip::new(transport.clone(), config)?;
    let work = Work::default();
    let (notifiers, _) = Notifiers::new();
    let feeder = ClipFeeder {
        work: Arc::clone(&work),
        controls: controls.clone(),
        notifier: notifiers.notifier().0,
        rendered: Frame::ZERO,
        page_bytes: capacity.page.get() * channels.channels().count() * size_of::<f32>(),
    };
    let handle = ClipHandle {
        readings: Readings::new(&controls),
        controls,
        transport,
        stream: Some(sound),
        built,
        channels,
        page: capacity.page.get(),
        audio: std::marker::PhantomData,
    };
    Ok((StreamedNode { clip, work }, handle, feeder))
}

impl ClipHandle {
    /// A second clip with the same config, silent nodes included, under `transport`.
    pub(crate) fn fork(
        &self,
        transport: impl Into<TransportSource>,
    ) -> Result<(Clip, ClipHandle), ClipError> {
        let transport = transport.into();
        let (clip, controls) = self.controls.fork(transport.clone())?;
        let handle = ClipHandle {
            readings: Readings::new(&controls),
            controls,
            transport,
            stream: None,
            built: self.built,
            channels: self.channels,
            page: 0,
            audio: std::marker::PhantomData,
        };
        Ok((clip, handle))
    }
}

impl StreamedClipHandle {
    pub(crate) fn fork(
        &self,
        transport: impl Into<TransportSource>,
    ) -> Result<(StreamedNode, StreamedClipHandle, ClipFeeder), ClipError> {
        let transport = transport.into();
        let (clip, controls) = self.controls.fork(transport.clone())?;
        let work = Work::default();
        let (notifiers, _) = Notifiers::new();
        let channels = self.channels.channels().count();
        let page = self.page;
        let feeder = ClipFeeder {
            work: Arc::clone(&work),
            controls: controls.clone(),
            notifier: notifiers.notifier().0,
            rendered: Frame::ZERO,
            page_bytes: page * channels * size_of::<f32>(),
        };
        let handle = ClipHandle {
            readings: Readings::new(&controls),
            controls,
            transport,
            stream: self.stream.clone(),
            built: self.built,
            channels: self.channels,
            page: self.page,
            audio: std::marker::PhantomData,
        };
        Ok((StreamedNode { clip, work }, handle, feeder))
    }
}

/// A clip prepared as if a graph had added it with the key that puts its work `offset` into the
/// hop, as `HopOffset::spread` counts them.
#[cfg(feature = "fft")]
pub(crate) struct Keyed {
    clip: Clip,
    key: NodeKey,
}

#[cfg(feature = "fft")]
impl Keyed {
    pub(crate) fn new(clip: Clip, offset: u32) -> Self {
        // The clip mixes its key by an odd factor, takes the high half and reverses its bits.
        const MIX: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut inverse = MIX;
        for _ in 0..5 {
            inverse = inverse.wrapping_mul(2_u64.wrapping_sub(MIX.wrapping_mul(inverse)));
        }
        let mixed = u64::from(offset.reverse_bits()) << 32;
        let key = NodeKey::new(mixed.wrapping_mul(inverse));
        Self { clip, key }
    }
}

#[cfg(feature = "fft")]
impl Node<f32> for Keyed {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        // The values the processor reads are reclaimed by this, for as long as a test runs.
        let collector = Box::leak(Box::new(Collector::new()));
        let mut keyed = PrepareContext::new(cx.config(), collector).with_key(self.key);
        self.clip.prepare(&mut keyed)
    }
}
