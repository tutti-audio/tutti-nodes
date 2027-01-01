//! A clip as an app has it: in a graph, its reading served by the graph's queue, its transport
//! moved by commands.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::time::Duration;
use tutti_buffers::{AudioBuf, ChannelMap, InterleavedMut, MaxBlock, SignalSpec};
use tutti_graph::{Graph, NodeKey, Port, Renderer, Wire, WorkQueue};
use tutti_graph_node::{
    AudioInput, BackgroundWork, Continuity, Declaration, Due, Io, Node, PrepareContext,
    PrepareError, Processor, Readiness, RenderMode, WorkContext, WorkError,
};
use tutti_nodes_clip::tutti_stream::{AudioSource, MemorySource};
use tutti_nodes_clip::{
    Clip, ClipAudio, ClipConfig, ClipControls, ClipError, ClipSound, ClipSourceError,
    HostTransportWriter, SetError, StreamCapacity, TransportPublisher,
};
use tutti_param::Controls;
use tutti_tempo::TempoMap;
use tutti_timeline::{
    At, Command, HostPosition, SecondsPerBeat, Segment, StopMode, TimeMap, Transport,
};
use tutti_units::{Beat, BeatDuration, Bpm, Frame, Gain, Latency, SampleRate, Samples, Seconds};

pub(crate) const BLOCK: usize = 512;
/// The frames of a beat at 120 BPM.
const BEAT: usize = 24_000;
/// The frames of the sound.
const LONG: usize = 480_000;

/// Frame `n` of the sound.
fn ramp(n: usize) -> f32 {
    (n % 65_521 + 1) as f32 / 65_536.0
}

pub(crate) fn audio() -> Arc<AudioBuf<f32>> {
    let samples: Vec<f32> = (0..LONG).map(ramp).collect();
    Arc::new(AudioBuf::from_mono(SampleRate::HZ_48000, &samples))
}

/// What is done to and seen of the sources of one sound.
#[derive(Default)]
pub(crate) struct Switch {
    pub(crate) broken: AtomicBool,
    /// Whether a read gives half of what is asked for, though the sound goes on.
    short: AtomicBool,
    /// Whether a read panics.
    panics: AtomicBool,
    /// Whether a source opened from now on is of a sound of one frame less.
    shortened: AtomicBool,
    opened: AtomicUsize,
    /// The sources dropped.
    closed: AtomicUsize,
    /// Whether a source opened from now on has only the first half of the sound, as of a file
    /// still being copied.
    half_copied: AtomicBool,
    /// How long a read takes, in milliseconds.
    slow: AtomicUsize,
}

struct Switched {
    memory: MemorySource,
    switch: Arc<Switch>,
    /// The frames it has, if fewer than it states.
    frames_held: Option<u64>,
}

impl Drop for Switched {
    fn drop(&mut self) {
        self.switch.closed.fetch_add(1, SeqCst);
    }
}

#[derive(Debug)]
struct Broken;

impl std::fmt::Display for Broken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the disk is gone")
    }
}

impl std::error::Error for Broken {}

impl AudioSource<f32> for Switched {
    type Error = Broken;

    fn spec(&self) -> SignalSpec {
        AudioSource::<f32>::spec(&self.memory)
    }

    fn frames(&self) -> Samples {
        AudioSource::<f32>::frames(&self.memory)
    }

    fn position(&self) -> Frame {
        AudioSource::<f32>::position(&self.memory)
    }

    fn seek(&mut self, frame: Frame) -> Result<(), Broken> {
        AudioSource::<f32>::seek(&mut self.memory, frame).map_err(|_| Broken)
    }

    fn read(&mut self, mut out: InterleavedMut<'_, f32>) -> Result<Samples, Broken> {
        assert!(!self.switch.panics.load(SeqCst), "a decoder's bug");
        if self.switch.broken.load(SeqCst) {
            return Err(Broken);
        }
        let slow = self.switch.slow.load(SeqCst);
        if slow > 0 {
            std::thread::sleep(Duration::from_millis(slow as u64));
        }
        if self.switch.short.load(SeqCst) {
            let channels = out.channels();
            let half = out.frames().get() / 2;
            let mut part = vec![0.0; half * channels.count()];
            let view = InterleavedMut::new(&mut part, channels).map_err(|_| Broken)?;
            let read = self.memory.read(view).map_err(|_| Broken)?;
            for (frame, &sample) in out.iter_mut().zip(&part).take(read.get()) {
                frame[0] = sample;
            }
            return Ok(read);
        }
        if let Some(frames_held) = self.frames_held {
            let at = AudioSource::<f32>::position(&self.memory).get();
            if at + out.frames().get() as u64 > frames_held {
                return Ok(Samples::new(0));
            }
        }
        self.memory.read(out).map_err(|_| Broken)
    }
}

/// A streamed sound of the ramp, and its switch.
pub(crate) fn streamed() -> (ClipSound, Arc<Switch>) {
    streamed_from(audio())
}

/// A streamed sound of `audio`, and its switch.
fn streamed_from(audio: Arc<AudioBuf<f32>>) -> (ClipSound, Arc<Switch>) {
    let switch = Arc::new(Switch::default());
    (streamed_with(audio, &switch), switch)
}

/// A streamed sound of `audio`, under `switch`, which its first source already obeys.
fn streamed_with(audio: Arc<AudioBuf<f32>>, switch: &Arc<Switch>) -> ClipSound {
    let kept = Arc::clone(switch);
    ClipSound::streamed(move || {
        kept.opened.fetch_add(1, SeqCst);
        let source = if kept.shortened.load(SeqCst) {
            let samples: Vec<f32> = (0..audio.frames().get() - 1).map(ramp).collect();
            MemorySource::new(Arc::new(AudioBuf::from_mono(
                SampleRate::HZ_48000,
                &samples,
            )))
        } else {
            MemorySource::new(Arc::clone(&audio))
        };
        let half_copied = kept.half_copied.load(SeqCst);
        Ok::<_, io::Error>(Switched {
            memory: source,
            switch: Arc::clone(&kept),
            frames_held: half_copied.then(|| audio.frames().get() as u64 / 2),
        })
    })
    .unwrap()
    .with_name("take.wav")
}

pub(crate) fn transport() -> Transport {
    Transport::new(
        TempoMap::constant(Bpm::new(120.0).unwrap()),
        Default::default(),
        SampleRate::HZ_48000,
        Samples::new(BLOCK),
    )
}

/// A graph, the queue of its works and what it has put out.
pub(crate) struct App {
    pub(crate) graph: Graph<f32>,
    renderer: Renderer<f32>,
    work: WorkQueue,
    speaker: Port<AudioInput>,
    /// What the queue reported.
    reports: Vec<(Option<NodeKey>, String)>,
    /// The errors of those reports.
    reported: Vec<WorkError>,
    out: Vec<f32>,
    keys: u64,
}

impl App {
    pub(crate) fn new(mode: RenderMode) -> Self {
        let parts = Graph::<f32>::builder()
            .max_block(MaxBlock::new(Samples::new(BLOCK)).unwrap())
            .mode(mode)
            .workers(0)
            .build()
            .unwrap();
        let mut graph = parts.graph;
        let speaker = graph
            .add_output(NodeKey::new(u64::MAX), ChannelMap::MONO)
            .unwrap();
        Self {
            graph,
            renderer: parts.renderer,
            work: parts.work_queue,
            speaker,
            reports: Vec::new(),
            reported: Vec::new(),
            out: Vec::new(),
            keys: 0,
        }
    }

    pub(crate) fn add(&mut self, node: impl Node<f32> + 'static) -> NodeKey {
        self.keys += 1;
        let key = NodeKey::new(self.keys);
        let declaration = self
            .graph
            .add(key, node)
            .map_err(|error| error.to_string())
            .unwrap();
        let [out] = declaration.audio_outputs().indices().unwrap();
        self.graph
            .connect(Wire::audio(Port::new(key, out), self.speaker))
            .unwrap();
        self.graph.commit().unwrap();
        // The renderer takes each commit before the next.
        self.block();
        key
    }

    /// Runs the works until none is due for a while. The queue puts off a work that was notified
    /// right after a step, so a short wait is waited.
    pub(crate) fn serve(&mut self) {
        let (reports, reported) = (&mut self.reports, &mut self.reported);
        for _ in 0..4 {
            let wait = self.work.run_for(Duration::from_secs(1), |failure| {
                let error = failure.error();
                let name = error.name().unwrap_or("");
                reports.push((failure.key(), format!("{name}: {error}")));
                reported.push(failure.into_error());
            });
            if wait > Duration::from_millis(11) {
                return;
            }
            std::thread::sleep(wait);
        }
    }

    /// Runs one step of one work: a clip reads a page at a step.
    pub(crate) fn step(&mut self) {
        self.work.run_for(Duration::ZERO, |_| {});
    }

    pub(crate) fn block(&mut self) {
        let out = &mut self.out;
        self.renderer.render(Samples::new(BLOCK), |_, _, planes| {
            out.extend_from_slice(planes.plane(0));
        });
    }

    /// Serves and renders `blocks` blocks.
    pub(crate) fn run(&mut self, blocks: usize) {
        for _ in 0..blocks {
            self.serve();
            self.block();
        }
    }

    pub(crate) fn now(&self) -> Frame {
        Frame::new(self.out.len() as u64)
    }

    /// Sends `command` for the next block.
    pub(crate) fn send(&mut self, transport: &mut TransportPublisher, command: Command) {
        transport.command(command, self.now()).unwrap();
    }

    pub(crate) fn last_block_is_silent(&self) -> bool {
        self.out[self.out.len() - BLOCK..].iter().all(|x| *x == 0.0)
    }

    /// The last block, against the sound's frames from `source` on.
    #[track_caller]
    pub(crate) fn last_block_is(&self, source: usize) {
        let block = &self.out[self.out.len() - BLOCK..];
        let expected: Vec<f32> = (source..source + BLOCK).map(ramp).collect();
        assert_eq!(block, expected, "from source frame {source}");
    }
}

pub(crate) fn play() -> Command {
    Command::Play { at: At::NextBlock }
}

pub(crate) fn seek(beat: f64, at: At) -> Command {
    Command::Seek {
        to: Beat::new(beat),
        at,
    }
}

/// A streamed clip of the ramp from beat 0, in an app, with the transport stopped.
pub(crate) fn app() -> (App, TransportPublisher, ClipControls, Arc<Switch>) {
    let mut app = App::new(RenderMode::Realtime);
    let transport = TransportPublisher::new(transport());
    let (sound, switch) = streamed();
    let (clip, controls) = Clip::new(&transport, sound, ClipConfig::new(Beat::ZERO)).unwrap();
    app.add(clip);
    (app, transport, controls, switch)
}

/// A seek that waits makes a clip not ready as soon as it is given, though nothing has rendered
/// and what plays now is loaded.
#[test]
fn a_seek_that_waits_is_not_ready_until_its_place_is_read() {
    for (name, at, more) in [
        ("next block", At::NextBlock, None),
        ("far ahead", At::Frame(Frame::new(9_600_000)), None),
        (
            "two waiting",
            At::Frame(Frame::new(96_000)),
            Some(At::Frame(Frame::new(192_000))),
        ),
    ] {
        let (mut app, mut transport, controls, _) = app();
        app.run(2);
        assert!(controls.is_ready(), "{name}: stopped at the start");
        app.send(&mut transport, play());
        app.run(2);
        assert!(controls.is_ready(), "{name}: playing");
        app.send(&mut transport, seek(8.0, at));
        assert!(!controls.is_ready(), "{name}: given, nothing rendered");
        if let Some(at) = more {
            app.send(&mut transport, seek(12.0, at));
            assert!(!controls.is_ready(), "{name}: the second");
        }
    }
}

/// Stopped, a clip is ready for a seek once it has read the new place, and plays from there.
#[test]
fn stopped_a_seek_is_read_at_once() {
    let (mut app, mut transport, controls, _) = app();
    app.run(2);
    assert!(controls.is_ready());
    app.send(&mut transport, seek(8.0, At::NextBlock));
    assert!(!controls.is_ready(), "given");
    app.block();
    transport.advance(app.now());
    assert!(!controls.is_ready(), "rendered, not read");
    // The queue is run at once: the seek woke the work, which would else wait for seconds.
    app.run(2);
    assert!(controls.is_ready(), "read");
    app.send(&mut transport, play());
    // The first block fades in.
    app.run(2);
    app.last_block_is(8 * BEAT + BLOCK);
    assert_eq!(controls.losses().not_loaded, Samples::ZERO);
}

/// A seek taken back before its frame leaves the clip ready where it is, once it has rendered.
#[test]
fn a_seek_that_is_cancelled_leaves_the_clip_ready() {
    let (mut app, mut transport, controls, _) = app();
    let started = app.out.len();
    app.send(&mut transport, play());
    app.run(4);
    let at = At::Frame(Frame::new(96_000));
    app.send(&mut transport, seek(8.0, at));
    assert!(!controls.is_ready(), "given");
    let cancelled = transport.cancel_if(app.now(), |_, _| true);
    assert_eq!(cancelled.len(), 1);
    app.run(2);
    assert!(controls.is_ready(), "taken back");
    app.last_block_is(app.out.len() - BLOCK - started);
    assert_eq!(controls.losses().not_loaded, Samples::ZERO);
}

/// Under a plug-in host nothing is told ahead: a jump is heard of in its block, the clip is silent
/// until it has read the new place, and a stopped jump is read at once.
#[test]
fn it_follows_a_hosts_transport() {
    let mut app = App::new(RenderMode::Realtime);
    let mut host = HostTransportWriter::new(SampleRate::HZ_48000, Samples::new(BLOCK));
    let (sound, _) = streamed();
    let (clip, controls) = Clip::new(&host, sound, ClipConfig::new(Beat::ZERO)).unwrap();
    app.add(clip);

    let mut block = |app: &mut App, playing: bool, beat: f64| {
        host.update(
            app.now(),
            HostPosition {
                playing,
                beat: Some(Beat::new(beat)),
                tempo: Bpm::new(120.0),
                ..HostPosition::default()
            },
        );
        // The block first: what the host says is heard of when its block comes.
        app.block();
        app.serve();
    };
    let a_block = BLOCK as f64 / BEAT as f64;

    app.serve();
    block(&mut app, false, 0.0);
    block(&mut app, false, 0.0);
    assert!(controls.is_ready(), "stopped at the start");
    for n in 0..4 {
        block(&mut app, true, n as f64 * a_block);
    }
    app.last_block_is(3 * BLOCK);
    assert!(controls.is_ready(), "playing");

    // A jump while it plays: what is not read yet is silent and counted.
    block(&mut app, true, 8.0);
    // What played fades out over 64 frames, and nothing of the new place is there.
    let jumped = &app.out[app.out.len() - BLOCK..];
    assert!(
        jumped[64..].iter().all(|x| *x == 0.0),
        "{:?}",
        &jumped[64..80]
    );
    for n in 1..4 {
        block(&mut app, true, 8.0 + n as f64 * a_block);
    }
    app.last_block_is(8 * BEAT + 3 * BLOCK);
    assert!(controls.is_ready(), "after the jump");
    let not_loaded = controls.losses().not_loaded;
    assert!(
        not_loaded.get() > 0 && not_loaded.get() <= 2 * BLOCK,
        "{not_loaded:?}"
    );

    // Stopped and moved: ready once read, and a play from there loses nothing.
    block(&mut app, false, 4.0);
    block(&mut app, false, 4.0);
    assert!(controls.is_ready(), "stopped on beat 4");
    block(&mut app, true, 4.0);
    block(&mut app, true, 4.0 + a_block);
    app.last_block_is(4 * BEAT + BLOCK);
    assert_eq!(controls.losses().not_loaded, not_loaded);
}

/// A value set while stopped is read at once, and what it changes is heard from the first block.
#[test]
fn stopped_a_value_that_is_set_is_read_at_once() {
    let (mut app, mut transport, controls, _) = app();
    app.run(2);
    let layout = tutti_nodes_clip::tutti_dsp_sample::SampleLayout::new(Samples::new(LONG))
        .unwrap()
        .with_region(Samples::new(100_000)..Samples::new(LONG))
        .unwrap();
    controls.set(controls.config().with_layout(layout)).unwrap();
    assert!(!controls.is_ready(), "set");
    app.run(2);
    assert!(controls.is_ready(), "read");
    app.send(&mut transport, play());
    app.run(2);
    app.last_block_is(100_000 + BLOCK);
    assert_eq!(controls.losses().not_loaded, Samples::ZERO);
}

/// A clip whose source fails says why, is reported once under its key, and is ready, since there
/// is nothing to wait for. A retry opens the source again. Offline, where the node reads for
/// itself, it is the same.
#[test]
fn a_source_that_fails_is_reported_once_and_retried() {
    for mode in [RenderMode::Realtime, RenderMode::Offline] {
        let mut app = App::new(mode);
        let mut transport = TransportPublisher::new(transport());
        let (sound, switch) = streamed();
        // Broken from the start: offline, the first block already reads.
        switch.broken.store(true, SeqCst);
        let (clip, controls) = Clip::new(&transport, sound, ClipConfig::new(Beat::ZERO)).unwrap();
        app.add(clip);
        app.run(4);
        app.serve();
        let fault = controls.fault().expect("a fault");
        assert!(fault.to_string().contains("the disk is gone"), "{fault}");
        assert_eq!(fault.name(), Some("take.wav"));
        assert_eq!(app.reports.len(), 1, "{mode:?}: {:?}", app.reports);
        assert_eq!(app.reports[0].0, Some(NodeKey::new(1)));
        assert!(
            app.reports[0].1.starts_with("take.wav: "),
            "{:?}",
            app.reports
        );
        assert!(controls.is_ready(), "nothing to wait for");

        // Still broken: it fails again, and says so again.
        controls.retry();
        assert!(controls.fault().is_none(), "until it fails again");
        app.run(2);
        app.serve();
        assert!(controls.fault().is_some());
        assert_eq!(app.reports.len(), 2, "{mode:?}: {:?}", app.reports);

        switch.broken.store(false, SeqCst);
        let opened = switch.opened.load(SeqCst);
        controls.retry();
        app.run(2);
        app.serve();
        assert!(controls.fault().is_none());
        assert_eq!(app.reports.len(), 2, "{mode:?}: {:?}", app.reports);
        assert_eq!(switch.opened.load(SeqCst), opened + 1);
        app.send(&mut transport, play());
        app.run(2);
        app.last_block_is(BLOCK);
    }
}

/// A node that counts how often its work is asked.
struct Counted {
    clip: Clip,
    asked: Arc<AtomicUsize>,
}

struct CountedWork(Box<dyn BackgroundWork>, Arc<AtomicUsize>);

impl BackgroundWork for CountedWork {
    fn due(&mut self, cx: &mut WorkContext<'_>) -> Due {
        self.1.fetch_add(1, SeqCst);
        self.0.due(cx)
    }

    fn step(&mut self, cx: &mut WorkContext<'_>) -> Result<(), WorkError> {
        self.0.step(cx)
    }
}

impl Node<f32> for Counted {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        self.clip.prepare(cx)
    }

    fn take_work(&mut self) -> Option<Box<dyn BackgroundWork>> {
        let work = Node::<f32>::take_work(&mut self.clip)?;
        Some(Box::new(CountedWork(work, Arc::clone(&self.asked))))
    }

    fn readiness(&self) -> Option<Box<dyn Readiness>> {
        Node::<f32>::readiness(&self.clip)
    }
}

/// A failed clip with nothing loaded costs nothing: its node is not called, so it counts no more
/// frames, and no block of it wakes its work.
#[test]
fn a_failed_clip_is_not_woken_by_its_blocks() {
    let mut app = App::new(RenderMode::Realtime);
    let mut transport = TransportPublisher::new(transport());
    let (sound, switch) = streamed();
    let (clip, controls) = Clip::new(&transport, sound, ClipConfig::new(Beat::ZERO)).unwrap();
    let asked = Arc::new(AtomicUsize::new(0));
    app.add(Counted {
        clip,
        asked: Arc::clone(&asked),
    });
    switch.broken.store(true, SeqCst);
    app.run(2);
    app.send(&mut transport, play());
    app.run(2);
    assert!(controls.fault().is_some());
    let before = asked.load(SeqCst);
    let not_loaded = controls.losses().not_loaded;
    app.run(100);
    assert_eq!(
        controls.losses().not_loaded,
        not_loaded,
        "the node was called"
    );
    let asks = asked.load(SeqCst) - before;
    assert!(asks <= 2, "asked {asks} times over 100 blocks");
}

/// A clip in an offline graph reads for itself: no queue is served, and nothing is missing.
#[test]
fn offline_it_reads_for_itself() {
    let mut app = App::new(RenderMode::Offline);
    let mut transport = TransportPublisher::new(transport());
    let (sound, _) = streamed();
    let (mut clip, controls) = Clip::new(&transport, sound, ClipConfig::new(Beat::ZERO)).unwrap();
    assert!(Node::<f32>::take_work(&mut clip).is_none());
    app.add(clip);
    let started = app.out.len();
    app.send(&mut transport, play());
    for _ in 0..400 {
        app.block();
    }
    let expected: Vec<f32> = (0..400 * BLOCK).map(ramp).collect();
    assert_eq!(app.out[started..], expected);
    assert_eq!(controls.losses().not_loaded, Samples::ZERO);
}

/// What would build another node is refused: another width, a loaded sound in place of a
/// streamed one, or another way with the pitch.
#[test]
fn set_refuses_what_needs_a_new_node() {
    let (_app, _transport, controls, _) = app();
    let config = controls.config();
    let loaded = (ClipSound::from(audio()), config.clone());
    let streamed = (controls.sound(), config);
    let Err(SetError::RefusedByCheck { value, reason }) =
        controls.check_changes(&streamed, &loaded)
    else {
        panic!("a loaded sound needs a new node");
    };
    assert_eq!(reason, ClipError::NeedsNewNode);
    assert!(value.0 == loaded.0);
    let refused = controls.set_sound(loaded.0, loaded.1).unwrap_err();
    assert!(
        matches!(
            refused,
            SetError::RefusedByCheck {
                reason: ClipError::NeedsNewNode,
                ..
            }
        ),
        "{refused:?}"
    );
    assert!(controls.sound() == streamed.0);
    #[cfg(feature = "fft")]
    {
        let pitch = tutti_nodes_clip::ClipPitch::Kept(Default::default());
        let kept = controls.config().with_pitch(pitch);
        assert_eq!(controls.check(&kept), Err(ClipError::NeedsNewNode));
        assert!(controls.set(kept).is_err());
    }
}

/// One source that reads more slowly than playback does not starve a clip beside it, with two
/// threads at the queue.
#[test]
fn beside_a_slow_source_a_clip_loses_nothing() {
    let mut app = App::new(RenderMode::Realtime);
    let mut transport = TransportPublisher::new(transport());
    let (sound, _) = streamed();
    let (clip, healthy) = Clip::new(&transport, sound, ClipConfig::new(Beat::ZERO)).unwrap();
    app.add(clip);
    let (sound, switch) = streamed();
    // Longer than the 85 ms of a page.
    switch.slow.store(200, SeqCst);
    let (clip, slow) = Clip::new(&transport, sound, ClipConfig::new(Beat::ZERO)).unwrap();
    app.add(clip);

    let threads: Vec<_> = (0..2)
        .map(|_| {
            let work = app.work.clone();
            std::thread::spawn(move || work.run(|failure| panic!("{}", failure.error())))
        })
        .collect();
    let started = std::time::Instant::now();
    while !healthy.is_ready() {
        app.block();
        assert!(started.elapsed() < Duration::from_secs(30), "never ready");
        std::thread::sleep(Duration::from_millis(1));
    }
    app.send(&mut transport, play());
    let block = Duration::from_secs_f64(BLOCK as f64 / 48_000.0);
    let start = std::time::Instant::now();
    for n in 0..300 {
        app.block();
        std::thread::sleep(
            (start + block * (n + 1)).saturating_duration_since(std::time::Instant::now()),
        );
    }
    assert_eq!(healthy.losses().not_loaded, Samples::ZERO);
    assert!(slow.losses().not_loaded.get() > 0, "the slow one kept up");

    app.work.close();
    for thread in threads {
        thread.join().unwrap();
    }
}

/// Removing a clip from the graph closes its source, though its controls are still held.
#[test]
fn a_removed_clip_closes_its_source() {
    let (mut app, _transport, _controls, switch) = app();
    app.run(2);
    let with_a_source = Arc::strong_count(&switch);
    app.graph.remove(NodeKey::new(1)).unwrap();
    app.graph.commit().unwrap();
    app.run(8);
    app.graph.reclaim();
    app.run(1);
    assert_eq!(Arc::strong_count(&switch), with_a_source - 1);
}

/// A clip taken out of its graph holds nothing of its sound, and reads ready, as the graph has
/// nothing to wait for from it, wherever the song moves.
#[test]
fn a_removed_clip_holds_nothing_and_reads_ready() {
    for mode in [RenderMode::Realtime, RenderMode::Offline] {
        let mut app = App::new(mode);
        let mut transport = TransportPublisher::new(transport());
        let (sound, _) = streamed();
        let (clip, controls) = Clip::new(&transport, sound, ClipConfig::new(Beat::ZERO)).unwrap();
        let key = app.add(clip);
        app.run(2);
        assert!(controls.memory_used() > 0, "{mode:?}");
        app.graph.remove(key).unwrap();
        app.graph.commit().unwrap();
        app.run(8);
        app.graph.reclaim();
        app.run(1);
        app.send(&mut transport, seek(8.0, At::NextBlock));
        assert_eq!(controls.memory_used(), 0, "{mode:?}");
        assert!(controls.is_ready(), "{mode:?}");
    }
}

/// A clip that has failed is not ready for a config it has been given and does not play yet: it
/// is ready once it runs it.
#[test]
fn a_failed_clip_is_not_ready_before_it_runs_what_was_set() {
    let (mut app, mut transport, controls, switch) = app();
    switch.broken.store(true, SeqCst);
    app.send(&mut transport, play());
    app.run(4);
    assert!(controls.fault().is_some());
    assert!(controls.is_ready(), "nothing to wait for");
    let gain = tutti_units::Gain::new(0.5);
    let generation = controls.set(controls.config().with_gain(gain)).unwrap();
    assert!(!controls.running().generation.has_reached(generation));
    assert!(!controls.is_ready(), "set, not run");
    app.run(2);
    assert!(controls.running().generation.has_reached(generation));
    assert!(controls.is_ready(), "run");
}

/// A node that declares a continuity, so that the graph takes a replacement of it for the same
/// node.
struct Carried {
    clip: Clip,
    continuity: Continuity,
}

impl Node<f32> for Carried {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let (mut declaration, processor) = self.clip.prepare(cx)?;
        declaration.set_continuity(self.continuity);
        Ok((declaration, processor))
    }

    fn take_work(&mut self) -> Option<Box<dyn BackgroundWork>> {
        Node::<f32>::take_work(&mut self.clip)
    }

    fn readiness(&self) -> Option<Box<dyn Readiness>> {
        Node::<f32>::readiness(&self.clip)
    }
}

/// A streamed clip replaced under its key by another of the same continuity, while the song
/// plays: the new one reads and plays from where the song is, and the old one lets its sound go.
#[test]
fn a_streamed_clip_is_replaced_under_a_continuity() {
    let mut app = App::new(RenderMode::Realtime);
    let mut transport = TransportPublisher::new(transport());
    let continuity = Continuity::new();
    let carried = |transport: &TransportPublisher, sound: ClipSound, config: ClipConfig| {
        let (clip, controls) = Clip::new(transport, sound, config).unwrap();
        (Carried { clip, continuity }, controls)
    };
    let (sound, first) = streamed();
    let (node, old) = carried(&transport, sound, ClipConfig::new(Beat::ZERO));
    let key = app.add(node);
    app.run(2);
    app.send(&mut transport, play());
    let started = app.out.len();
    app.run(4);
    let held = Arc::strong_count(&first);

    let (sound, _) = streamed();
    let layout = tutti_nodes_clip::tutti_dsp_sample::SampleLayout::new(Samples::new(LONG))
        .unwrap()
        .with_region(Samples::new(100_000)..Samples::new(LONG))
        .unwrap();
    let config = ClipConfig::new(Beat::ZERO).with_layout(layout);
    let (node, new) = carried(&transport, sound, config);
    app.graph.remove(key).unwrap();
    let declaration = app
        .graph
        .add(key, node)
        .map_err(|error| error.to_string())
        .unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    app.graph
        .connect(Wire::audio(Port::new(key, out), app.speaker))
        .unwrap();
    app.graph.commit().unwrap();
    assert!(!app.graph.is_ready(), "the new one has read nothing");
    app.run(8);
    app.graph.reclaim();
    app.run(2);
    assert!(app.graph.is_ready());
    app.last_block_is(100_000 + app.out.len() - BLOCK - started);
    assert!(Arc::strong_count(&first) < held, "the old source is open");
    assert_eq!(old.memory_used(), 0);
    assert!(new.memory_used() > 0);
    assert!(app.reports.is_empty(), "{:?}", app.reports);
}

/// A seek that the transport holds back while a commit changes the graph's latency is read once it
/// is given back, and heard whole from the frame it then takes effect on.
#[test]
fn a_seek_held_back_during_a_commit_is_read_and_heard_whole() {
    let (mut app, mut transport, controls, _) = app();
    app.run(2);
    app.send(&mut transport, play());
    app.run(4);
    app.send(&mut transport, seek(8.0, At::NextBlock));
    let now = app.now();
    let latency = 600;
    let committed = transport.change_latency(
        Samples::new(latency),
        || now,
        || {
            // The work runs while the seek is held back, as threads at the queue would.
            app.serve();
            let late = Late(Latency::new(Samples::new(latency)).unwrap());
            app.graph
                .add(NodeKey::new(2), late)
                .map(|added| added.audio_outputs().indices().unwrap())
                .map_err(|error| error.to_string())
                .and_then(|[out]: [_; 1]| {
                    let from = Port::new(NodeKey::new(2), out);
                    app.graph
                        .connect(Wire::audio(from, app.speaker))
                        .map_err(|error| error.to_string())
                })?;
            app.graph.commit().map_err(|error| error.to_string())
        },
    );
    committed.unwrap();
    assert!(!controls.is_ready(), "given back, not read");
    // The new graph may render its first frame three blocks after `now`.
    let seek_at = now.get() as usize + 3 * BLOCK + latency;
    app.run(9);
    assert!(controls.is_ready());
    // Past the fade, the song from the place sought, on the frames the seek took.
    let from = seek_at + 64;
    let expected: Vec<f32> = (from..app.out.len())
        .map(|n| ramp(8 * BEAT + n - seek_at))
        .collect();
    assert_eq!(app.out[from..], expected);
    assert_eq!(controls.losses().not_loaded, Samples::ZERO);
}

/// A silent source that declares a latency.
struct Late(Latency);

struct Silent(tutti_graph_node::AudioOutput);

impl Node<f32> for Late {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        declaration.set_latency(self.0);
        Ok((declaration, Box::new(Silent(out))))
    }
}

impl Processor<f32> for Silent {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.audio_output(self.0).plane_mut(0).fill(0.0);
    }
}

/// A source reads all it is asked for but at its end, so one that reads short has ended early:
/// its clip fails and says so, at the graph's rate and through a conversion.
#[test]
fn a_source_that_reads_short_has_ended_early() {
    for rate in [SampleRate::HZ_48000, SampleRate::HZ_44100] {
        let mut app = App::new(RenderMode::Realtime);
        let transport = TransportPublisher::new(transport());
        let samples = vec![0.25; 100_000];
        let (sound, switch) = streamed_from(Arc::new(AudioBuf::from_mono(rate, &samples)));
        switch.short.store(true, SeqCst);
        let (clip, controls) = Clip::new(&transport, sound, ClipConfig::new(Beat::ZERO)).unwrap();
        app.add(clip);
        app.run(4);
        let fault = controls.fault().expect("a fault");
        let is_ended_early = |error: &WorkError| {
            matches!(
                error.get_ref().downcast_ref(),
                Some(ClipSourceError::EndedEarly { frame }) if frame.get() < 100_000
            )
        };
        assert!(is_ended_early(&fault), "{rate:?}: {fault}");
        assert!(
            app.reported.first().is_some_and(is_ended_early),
            "{rate:?}: {:?}",
            app.reports
        );
        assert_eq!(app.reports.len(), 1, "{rate:?}: {:?}", app.reports);
        assert!(controls.is_ready(), "{rate:?}: nothing to wait for");
    }
}

/// The error the clip made itself, from its controls and from the queue's report, which are to
/// agree.
#[track_caller]
fn source_error(app: &App, controls: &ClipControls) -> ClipSourceError {
    let clip_error = |error: &WorkError| error.get_ref().downcast_ref::<ClipSourceError>().cloned();
    let fault = controls.fault().expect("a fault");
    let error_of_fault = clip_error(&fault).unwrap_or_else(|| panic!("not the clip's: {fault}"));
    assert_eq!(
        app.reported.last().and_then(clip_error),
        Some(error_of_fault.clone())
    );
    error_of_fault
}

/// A source that panics as it reads faults its clip with the panic's message.
#[test]
fn a_source_that_panics_says_so() {
    let (mut app, _transport, controls, switch) = app();
    switch.panics.store(true, SeqCst);
    app.run(4);
    assert_eq!(
        source_error(&app, &controls),
        ClipSourceError::Panicked("a decoder's bug".into())
    );
}

/// A source opened again after a failure that is not of the sound's length faults its clip as
/// changed, with what the new one has.
#[test]
fn a_source_that_comes_back_changed_says_so() {
    let (mut app, _transport, controls, switch) = app();
    switch.broken.store(true, SeqCst);
    app.run(4);
    switch.broken.store(false, SeqCst);
    switch.shortened.store(true, SeqCst);
    controls.retry();
    app.run(2);
    let error = source_error(&app, &controls);
    assert!(
        matches!(error, ClipSourceError::Changed { frames, .. } if frames.get() == LONG - 1),
        "{error}"
    );
}

/// Stopped, a clip is ready soon after the song has moved, as a program has it: threads at the
/// queue, the graph rendering, and the publisher told how far. Nothing else wakes the work, which
/// would else look again only after seconds.
#[test]
fn stopped_a_clip_is_ready_soon_after_the_song_moves() {
    let (mut app, mut transport, controls, _) = app();
    let work = app.work.clone();
    let thread = std::thread::spawn(move || work.run(|failure| panic!("{}", failure.error())));
    let block = |app: &mut App, transport: &mut TransportPublisher| {
        app.block();
        transport.advance(app.now());
        std::thread::sleep(Duration::from_millis(1));
    };
    let ready_soon =
        |app: &mut App, transport: &mut TransportPublisher, controls: &ClipControls, what| {
            // The work reads what was just given before the block that passes its frame, as it
            // does beside an audio callback.
            std::thread::sleep(Duration::from_millis(50));
            let started = std::time::Instant::now();
            // Some blocks first: the song has moved once the frame of the command is rendered.
            for _ in 0..4 {
                block(app, transport);
            }
            while !controls.is_ready() {
                block(app, transport);
                let waited = started.elapsed();
                assert!(waited < Duration::from_millis(900), "{what}: not ready");
            }
        };
    ready_soon(&mut app, &mut transport, &controls, "at the start");
    app.send(&mut transport, seek(8.0, At::NextBlock));
    ready_soon(&mut app, &mut transport, &controls, "a stopped seek");
    app.send(&mut transport, play());
    for _ in 0..4 {
        block(&mut app, &mut transport);
    }
    app.send(
        &mut transport,
        Command::Stop {
            at: At::NextBlock,
            mode: StopMode::Pause,
        },
    );
    ready_soon(&mut app, &mut transport, &controls, "a pause");
    app.send(&mut transport, seek(2.0, At::NextBlock));
    ready_soon(&mut app, &mut transport, &controls, "a seek after a pause");

    app.work.close();
    thread.join().unwrap();
}

/// A loaded sound gives its audio, the very buffer it was made of, and a streamed one gives none.
#[test]
fn only_a_loaded_sound_has_audio() {
    let buffer = audio();
    let loaded = ClipSound::from(Arc::clone(&buffer));
    let Some(ClipAudio::Float(held)) = loaded.audio() else {
        panic!("the audio of a loaded sound");
    };
    assert!(Arc::ptr_eq(held, &buffer));
    assert!(streamed().0.audio().is_none());
}

/// Offline a clip reads for itself, so a retry has to have its node called, though it failed with
/// nothing loaded and sleeps.
#[test]
fn offline_a_clip_that_failed_before_it_loaded_anything_is_tried_again() {
    let mut app = App::new(RenderMode::Offline);
    let mut transport = TransportPublisher::new(transport());
    let (sound, switch) = streamed();
    switch.broken.store(true, SeqCst);
    let (clip, controls) = Clip::new(&transport, sound, ClipConfig::new(Beat::ZERO)).unwrap();
    app.add(clip);
    let played = app.out.len();
    app.send(&mut transport, play());
    app.run(4);
    assert!(controls.fault().is_some());
    assert!(app.out.iter().all(|&sample| sample == 0.0));
    switch.broken.store(false, SeqCst);
    controls.retry();
    app.run(2);
    assert!(controls.fault().is_none(), "{:?}", controls.fault());
    app.last_block_is(app.out.len() - played - BLOCK);
}

/// A source that ended early is closed, and a retry opens it again, so a file that is whole by
/// then is read.
#[test]
fn a_source_that_ended_early_is_closed_and_opened_again() {
    for rate in [SampleRate::HZ_48000, SampleRate::HZ_44100] {
        let mut app = App::new(RenderMode::Realtime);
        let transport = TransportPublisher::new(transport());
        let samples = vec![0.25; 4_000];
        let audio = Arc::new(AudioBuf::from_mono(rate, &samples));
        let switch = Arc::new(Switch::default());
        switch.half_copied.store(true, SeqCst);
        let sound = streamed_with(audio, &switch);
        let (clip, controls) = Clip::new(&transport, sound, ClipConfig::new(Beat::ZERO)).unwrap();
        app.add(clip);
        app.run(4);
        assert!(controls.fault().is_some(), "{rate:?}");
        let open = switch.opened.load(SeqCst) - switch.closed.load(SeqCst);
        assert_eq!(open, 0, "{rate:?}: a source that failed is closed");

        switch.half_copied.store(false, SeqCst);
        controls.retry();
        app.run(4);
        assert!(
            controls.fault().is_none(),
            "{rate:?}: {:?}",
            controls.fault()
        );
    }
}

/// An error that panics when it is dropped, the first time.
#[derive(Debug)]
struct Brittle(Arc<AtomicBool>);

impl std::fmt::Display for Brittle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("brittle")
    }
}

impl std::error::Error for Brittle {}

impl Drop for Brittle {
    fn drop(&mut self) {
        assert!(self.0.swap(true, SeqCst), "a bug in an error's drop");
    }
}

/// A source whose reads fail with a [`Brittle`] error while `broken`.
struct FailsBrittly {
    memory: MemorySource,
    broken: Arc<AtomicBool>,
    has_panicked: Arc<AtomicBool>,
}

impl AudioSource<f32> for FailsBrittly {
    type Error = Brittle;

    fn spec(&self) -> SignalSpec {
        AudioSource::<f32>::spec(&self.memory)
    }

    fn frames(&self) -> Samples {
        AudioSource::<f32>::frames(&self.memory)
    }

    fn position(&self) -> Frame {
        AudioSource::<f32>::position(&self.memory)
    }

    fn seek(&mut self, frame: Frame) -> Result<(), Brittle> {
        AudioSource::<f32>::seek(&mut self.memory, frame).expect("a frame of the sound");
        Ok(())
    }

    fn read(&mut self, out: InterleavedMut<'_, f32>) -> Result<Samples, Brittle> {
        if self.broken.load(SeqCst) {
            return Err(Brittle(Arc::clone(&self.has_panicked)));
        }
        Ok(self.memory.read(out).expect("a view of the sound's width"))
    }
}

/// The source's error is the program's code, so a panic as a retry drops it does not end the
/// clip's work.
#[test]
fn an_error_that_panics_in_its_drop_does_not_end_the_work() {
    let broken = Arc::new(AtomicBool::new(true));
    let has_panicked = Arc::new(AtomicBool::new(false));
    let audio = audio();
    let (kept_broken, kept_panicked) = (Arc::clone(&broken), Arc::clone(&has_panicked));
    let sound = ClipSound::streamed(move || {
        Ok::<_, io::Error>(FailsBrittly {
            memory: MemorySource::new(Arc::clone(&audio)),
            broken: Arc::clone(&kept_broken),
            has_panicked: Arc::clone(&kept_panicked),
        })
    })
    .unwrap();
    let mut app = App::new(RenderMode::Realtime);
    let mut transport = TransportPublisher::new(transport());
    let (clip, controls) = Clip::new(&transport, sound, ClipConfig::new(Beat::ZERO)).unwrap();
    app.add(clip);
    app.run(4);
    assert!(controls.fault().is_some());
    // The clip's are the last clones of the error.
    app.reported.clear();
    assert!(!has_panicked.load(SeqCst), "not dropped yet");
    broken.store(false, SeqCst);
    controls.retry();
    let played = app.out.len();
    app.send(&mut transport, play());
    app.run(4);
    assert!(has_panicked.load(SeqCst), "the retry drops it");
    assert!(controls.fault().is_none(), "{:?}", controls.fault());
    app.last_block_is(app.out.len() - played - BLOCK);
}

/// Cues are part of the config, like all else that is set, so a new clip of a clip's config and a
/// fork have them. A clip has no parameter cells to list.
#[test]
fn cues_go_where_the_config_goes() {
    let transport = TransportPublisher::new(transport());
    let (sound, _) = streamed();
    let capacity = StreamCapacity {
        cues: 2,
        ..StreamCapacity::default()
    };
    let (sound, config) = (sound.with_capacity(capacity), ClipConfig::new(Beat::ZERO));
    let (_clip, controls) = Clip::new(&transport, sound, config).unwrap();
    assert!(controls.params().is_empty());
    let cues = [Beat::new(4.0), Beat::new(8.0)];
    controls.set_cues(&cues).unwrap();
    assert_eq!(*controls.cues(), cues);

    let (_again, again) = Clip::new(&transport, controls.sound(), controls.config()).unwrap();
    assert_eq!(*again.cues(), cues);
    let (_fork, fork) = controls.fork(&transport).unwrap();
    assert_eq!(*fork.cues(), cues);

    controls
        .set(controls.config().with_cues([Beat::new(1.0)]))
        .unwrap();
    assert_eq!(*controls.cues(), [Beat::new(1.0)]);

    let too_many = controls.config().with_cues([Beat::ZERO; 3]);
    let refused = Clip::new(&transport, controls.sound(), too_many.clone()).map(|_| ());
    assert_eq!(refused, Err(ClipError::Cues { cues: 3, most: 2 }));
    assert!(controls.set(too_many).is_err());
    assert_eq!(*controls.cues(), [Beat::new(1.0)]);
}

/// The program's own error, of opening its source.
#[derive(Debug, PartialEq)]
struct Unmounted;

impl std::fmt::Display for Unmounted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the drive is not mounted")
    }
}

impl std::error::Error for Unmounted {}

/// Faults a clip whose source is opened once, then fails to open with `error`, and returns the
/// fault.
fn fault_of_reopening<E>(error: fn() -> E) -> WorkError
where
    E: Into<Box<dyn std::error::Error + Send + Sync>> + std::fmt::Debug + 'static,
{
    let switch = Arc::new(Switch::default());
    switch.broken.store(true, SeqCst);
    let kept = Arc::clone(&switch);
    let audio = audio();
    let sound = ClipSound::streamed(move || {
        if kept.opened.fetch_add(1, SeqCst) > 0 {
            return Err(error());
        }
        Ok(Switched {
            memory: MemorySource::new(Arc::clone(&audio)),
            switch: Arc::clone(&kept),
            frames_held: None,
        })
    })
    .unwrap();
    let mut app = App::new(RenderMode::Realtime);
    let transport = TransportPublisher::new(transport());
    let (clip, controls) = Clip::new(&transport, sound, ClipConfig::new(Beat::ZERO)).unwrap();
    app.add(clip);
    app.run(4);
    controls.retry();
    app.run(4);
    controls.fault().expect("a fault")
}

/// An error of opening a source, boxed or not, is found in the fault as the program's own type.
#[test]
fn a_source_may_fail_to_open_with_a_boxed_error() {
    let own = fault_of_reopening(|| Unmounted);
    assert_eq!(own.get_ref().downcast_ref(), Some(&Unmounted));
    let boxed = fault_of_reopening(|| Box::<dyn std::error::Error + Send + Sync>::from(Unmounted));
    assert_eq!(boxed.get_ref().downcast_ref(), Some(&Unmounted));
}

/// What the controls set stays beside what a change sets, and a change that cannot be played is
/// refused as `set` refuses it, with the sound and the whole config.
#[test]
fn set_changes_keeps_what_was_set_beside_it() {
    let transport = TransportPublisher::new(transport());
    let described = (streamed().0, ClipConfig::new(Beat::ZERO));
    let (_clip, controls) =
        Clip::new(&transport, described.0.clone(), described.1.clone()).unwrap();
    controls
        .set(controls.config().with_gain(Gain::new(0.5)))
        .unwrap();

    let mut later = described.clone();
    later.1.start = Beat::new(4.0);
    assert_eq!(controls.check_changes(&described, &later), Ok(()));
    assert_eq!(controls.config().start, Beat::ZERO, "a check sets nothing");
    controls.set_changes(&described, &later).unwrap();
    assert_eq!(controls.config().start, Beat::new(4.0));
    assert_eq!(controls.config().gain, Gain::new(0.5));

    let other = (streamed().0, ClipConfig::new(Beat::new(4.0)));
    for refused in [
        controls.check_changes(&later, &other),
        controls.set_changes(&later, &other).map(|_| ()),
    ] {
        let Err(SetError::RefusedByCheck { value, reason }) = refused else {
            panic!("another streamed sound needs a new node: {refused:?}");
        };
        assert_eq!(reason, ClipError::NeedsNewNode);
        assert_eq!(value.1.gain, Gain::new(0.5));
        assert!(value.0 == other.0);
    }
    assert!(controls.sound() == described.0);
}

/// Another sound that the node can play is taken by a change, and a sound that the change does
/// not replace stays what was set beside it.
#[test]
fn set_changes_takes_the_sound_that_differs() {
    let transport = TransportPublisher::new(transport());
    let sound_of = |frames| {
        let samples = vec![0.5; frames];
        ClipSound::from(AudioBuf::from_mono(SampleRate::HZ_48000, &samples))
    };
    let described = (sound_of(48), ClipConfig::new(Beat::ZERO));
    let (_clip, controls): (Clip, _) =
        Clip::new(&transport, described.0.clone(), described.1.clone()).unwrap();

    let retake = sound_of(96);
    controls
        .set_sound(retake.clone(), controls.config())
        .unwrap();
    let mut later = described.clone();
    later.1.start = Beat::new(2.0);
    controls.set_changes(&described, &later).unwrap();
    assert!(controls.sound() == retake);

    let replaced = (sound_of(24), later.1.clone());
    controls.set_changes(&later, &replaced).unwrap();
    assert!(controls.sound() == replaced.0);
    assert_eq!(controls.config().start, Beat::new(2.0));
}

/// A change is one step: nothing that another thread sets meanwhile is put back to what it was.
#[test]
fn set_changes_loses_nothing_that_another_thread_sets() {
    let transport = TransportPublisher::new(transport());
    let described = (streamed().0, ClipConfig::new(Beat::ZERO));
    let (_clip, controls) =
        Clip::new(&transport, described.0.clone(), described.1.clone()).unwrap();
    let start_together = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut from = described.clone();
            start_together.wait();
            for beat in 1..20_000 {
                let mut to = from.clone();
                to.1.start = Beat::new(beat as f64);
                controls.set_changes(&from, &to).unwrap();
                assert_eq!(controls.config().start, to.1.start, "its own start");
                from = to;
            }
        });
        let mut from = described.clone();
        start_together.wait();
        for beat in 1..20_000 {
            let mut to = from.clone();
            to.1.length = Some(BeatDuration::new(beat as f64));
            controls.set_changes(&from, &to).unwrap();
            assert_eq!(controls.config().length, to.1.length, "its own length");
            from = to;
        }
    });
}

/// The pair is from one reading: with another thread giving the clip one sound with its config
/// and then another, no pair mixes them.
#[test]
fn sound_and_config_never_mixes_two_sets() {
    let transport = TransportPublisher::new(transport());
    let sound_of = || ClipSound::from(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.5; 48]));
    let first = (sound_of(), ClipConfig::new(Beat::ZERO));
    let second = (sound_of(), ClipConfig::new(Beat::new(8.0)));
    let (_clip, controls): (Clip, _) =
        Clip::new(&transport, first.0.clone(), first.1.clone()).unwrap();
    let is_done = AtomicBool::new(false);
    let start_together = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            start_together.wait();
            for _ in 0..20_000 {
                for (sound, config) in [&second, &first] {
                    controls.set_sound(sound.clone(), config.clone()).unwrap();
                }
            }
            is_done.store(true, SeqCst);
        });
        start_together.wait();
        while !is_done.load(SeqCst) {
            let (sound, config) = controls.sound_and_config();
            assert_eq!(
                sound == first.0,
                config == first.1,
                "a sound with the other's config"
            );
        }
    });
}

/// The name is a part of the sound, so that a program that keeps what a clip plays by comparing
/// it sees a sound that was renamed.
#[test]
fn a_sound_with_another_name_is_not_equal() {
    let loaded = ClipSound::from(audio()).with_name("take.wav");
    for sound in [loaded, streamed().0] {
        assert!(sound == sound.clone());
        assert!(sound == sound.clone().with_name("take.wav"));
        assert!(sound != sound.clone().with_name("new.wav"));
    }
}

/// A new name alone needs no new node, of a streamed sound neither, and is what the controls then
/// give to save.
#[test]
fn a_renamed_sound_reaches_the_controls() {
    let transport = TransportPublisher::new(transport());
    for sound in [ClipSound::from(audio()), streamed().0] {
        let described = (sound, ClipConfig::new(Beat::ZERO));
        let (_clip, controls) =
            Clip::new(&transport, described.0.clone(), described.1.clone()).unwrap();

        let renamed = (
            described.0.clone().with_name("new.wav"),
            described.1.clone(),
        );
        assert_eq!(controls.check_changes(&described, &renamed), Ok(()));
        controls.set_changes(&described, &renamed).unwrap();
        assert_eq!(controls.sound().name(), Some("new.wav"));

        let again = renamed.0.clone().with_name("newer.wav");
        controls.set_sound(again, controls.config()).unwrap();
        assert_eq!(controls.sound_and_config().0.name(), Some("newer.wav"));

        // A change of something else leaves the name the clip has.
        let mut later = renamed.clone();
        later.1.start = Beat::new(4.0);
        controls.set_changes(&renamed, &later).unwrap();
        assert_eq!(controls.sound().name(), Some("newer.wav"));
    }
}

/// A sound that was set through the controls is not given back for the new name of the one it
/// replaced.
#[test]
fn a_new_name_does_not_bring_a_replaced_sound_back() {
    let transport = TransportPublisher::new(transport());
    let described = (ClipSound::from(audio()), ClipConfig::new(Beat::ZERO));
    let (_clip, controls): (Clip, _) =
        Clip::new(&transport, described.0.clone(), described.1.clone()).unwrap();
    let retake = ClipSound::from(AudioBuf::from_mono(SampleRate::HZ_48000, &[0.5; 96]))
        .with_name("retake.wav");
    controls
        .set_sound(retake.clone(), controls.config())
        .unwrap();

    let renamed = (
        described.0.clone().with_name("new.wav"),
        described.1.clone(),
    );
    controls.set_changes(&described, &renamed).unwrap();
    assert!(controls.sound() == retake);
}

/// Renaming a sound while it plays changes no frame of what is heard.
#[test]
fn a_new_name_is_not_heard() {
    let configs = [
        ClipConfig::new(Beat::ZERO),
        #[cfg(feature = "fft")]
        ClipConfig::new(Beat::ZERO)
            .with_pitch(tutti_nodes_clip::ClipPitch::Kept(Default::default())),
    ];
    for (config, is_quieter) in configs
        .iter()
        .flat_map(|config| [(config, false), (config, true)])
    {
        for is_streamed in [false, true] {
            let heard = |is_renamed: bool| {
                let mut app = App::new(RenderMode::Offline);
                let mut transport = TransportPublisher::new(transport());
                let sound = if is_streamed {
                    streamed().0
                } else {
                    ClipSound::from(audio())
                };
                let described = (sound, config.clone());
                let (clip, controls) =
                    Clip::new(&transport, described.0.clone(), described.1.clone()).unwrap();
                app.add(clip);
                app.send(&mut transport, play());
                app.run(20);
                let mut changed = described.clone();
                if is_renamed {
                    changed.0 = changed.0.with_name("new.wav");
                }
                if is_quieter {
                    changed.1.gain = Gain::new(0.5);
                }
                controls.set_changes(&described, &changed).unwrap();
                app.run(20);
                app.out
            };
            let plain = heard(false);
            assert!(plain.iter().any(|sample| *sample != 0.0));
            assert_eq!(
                heard(true),
                plain,
                "streamed: {is_streamed}, quieter: {is_quieter}, {config:?}"
            );
        }
    }
}

/// An error of a streamed sound calls it by the name it has when it fails.
#[test]
fn an_error_calls_a_renamed_sound_by_its_new_name() {
    // A rename alone, and one beside another change.
    for is_quieter in [false, true] {
        let mut app = App::new(RenderMode::Realtime);
        let mut transport = TransportPublisher::new(transport());
        let (sound, switch) = streamed();
        let (clip, controls) =
            Clip::new(&transport, sound.clone(), ClipConfig::new(Beat::ZERO)).unwrap();
        app.add(clip);
        app.run(2);
        let mut config = controls.config();
        if is_quieter {
            config.gain = Gain::new(0.5);
        }
        controls
            .set_sound(sound.with_name("new.wav"), config)
            .unwrap();
        switch.broken.store(true, SeqCst);
        app.send(&mut transport, seek(8.0, At::NextBlock));
        app.send(&mut transport, play());
        app.run(8);
        let fault = controls.fault().expect("a fault");
        assert_eq!(fault.name(), Some("new.wav"));
        assert!(
            app.reports[0].1.starts_with("new.wav: "),
            "{:?}",
            app.reports
        );
    }
}

/// A tempo that changed since the config was set can be one it would now be refused at. A new
/// name alone is taken all the same.
#[test]
fn a_new_name_is_taken_where_the_tempo_has_outrun_the_config() {
    let segment = |start: f64| Segment::<Beat> {
        start: BeatDuration::new(start),
        source: Seconds::new(start * 0.5),
        slope: SecondsPerBeat::new(0.5).unwrap(),
    };
    // 240 frames at 120 BPM, 48 at 600: under the shortest.
    let short = TimeMap::new([segment(0.0), segment(0.01)]).unwrap();
    // 1.5 source frames a frame at 120 BPM, 3 at 240: over the capacity's 2.
    let fast = TimeMap::new([Segment::<Beat> {
        start: BeatDuration::new(0.0),
        source: Seconds::new(0.0),
        slope: SecondsPerBeat::new(0.75).unwrap(),
    }])
    .unwrap();
    for (sound, map, bpm) in [
        (ClipSound::from(audio()), short, 600.0),
        (streamed().0, fast, 240.0),
    ] {
        let mut publisher = TransportPublisher::new(transport());
        let described = (sound, ClipConfig::new(Beat::ZERO).with_map(map));
        let (_clip, controls) =
            Clip::new(&publisher, described.0.clone(), described.1.clone()).unwrap();
        let set_last = controls.set(described.1.clone()).unwrap();

        let tempo = Command::Tempo {
            map: TempoMap::constant(Bpm::new(bpm).unwrap()),
            at: At::NextBlock,
        };
        publisher.command(tempo, Frame::ZERO).unwrap();
        publisher.advance(Frame::new(BLOCK as u64));
        controls
            .check(&described.1)
            .expect_err("the config no longer passes");

        let renamed = (
            described.0.clone().with_name("new.wav"),
            described.1.clone(),
        );
        assert_eq!(controls.check_changes(&described, &renamed), Ok(()));
        let taken = controls.set_changes(&described, &renamed).unwrap();
        assert_eq!(taken, set_last, "nothing is published");
        assert_eq!(controls.sound().name(), Some("new.wav"));

        let again = renamed.0.clone().with_name("newer.wav");
        controls.set_sound(again, controls.config()).unwrap();
        assert_eq!(controls.sound().name(), Some("newer.wav"));
    }
}

/// A streamed clip that keeps its pitch and is served only after the song has passed its end is
/// ready: a priming begun for a place that sounds no more waits for nothing.
#[cfg(feature = "fft")]
#[test]
fn a_clip_served_after_its_end_is_ready() {
    let mut app = App::new(RenderMode::Realtime);
    let mut transport = TransportPublisher::new(crate::clip_test_setup::stopped(0.0));
    let (sound, _switch) = streamed();
    let config = ClipConfig::new(Beat::ZERO)
        .with_length(BeatDuration::new(0.3))
        .with_pitch(tutti_nodes_clip::ClipPitch::Kept(Default::default()));
    let (clip, controls) = Clip::new(&transport, sound, config).unwrap();
    app.add(clip);
    app.send(&mut transport, play());
    // The reader gets no turn.
    for _ in 0..15 {
        app.block();
        transport.advance(app.now());
    }
    for _ in 0..5_000 {
        app.serve();
        app.block();
        transport.advance(app.now());
        if controls.is_ready() {
            return;
        }
    }
    panic!("not ready: fault {:?}", controls.fault().is_some());
}
