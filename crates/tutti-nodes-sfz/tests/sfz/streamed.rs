//! A streamed instrument: the node with its feeder renders what the node renders of the same
//! instrument loaded whole. The samples are generated, and no test waits on a clock: it runs the
//! feeder and renders by turns.

use std::future::Future;
use std::io::Cursor;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Waker};

use arc_lend::Collector;
#[cfg(any(feature = "decode-flac", feature = "decode-vorbis"))]
use tutti_buffers::AudioBuf;
use tutti_buffers::{Float, MaxBlock};
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::tutti_rt_notify::{Listener, Notifiers};
use tutti_graph_node::{
    Alignment, Arrival, AudioInput, AudioOutput, BackgroundWork, Due, ErrorReceiver, EventInput,
    Node, OutputFrame, PrepareContext, RenderConfig, RenderMode, WorkContext, WorkError,
};
use tutti_nodes_contract::allocates_nothing;
use tutti_nodes_sfz::{
    Fault, Lead, LoadSfz, LoadedSfz, OpenSampleError, Outputs, SfzConfig, SfzControls, SfzNode,
    StreamSettings,
};
use tutti_rt_lock::Mutex;
use tutti_sfz::SampleSource;
use tutti_sfz_file::{Limits, NoIncludes, Text};
use tutti_ump::Ump;
use tutti_units::{Frame, SampleRate, Samples, Seconds};

use crate::support::{LENGTH, level, off, on, serve, wav};

/// The frames of output a voice has in memory at the default lead and a rate of one.
const LEAD: usize = 4_800;

/// The sample files, and the ones a test has broken since the load.
#[derive(Clone, Default)]
struct Disk {
    /// The files that no longer open.
    gone: Arc<Mutex<Vec<&'static str>>>,
    /// The files rewritten with half their frames.
    short: Arc<Mutex<Vec<&'static str>>>,
}

#[derive(Debug, thiserror::Error)]
#[error("no such file")]
struct NoFile;

/// A value from -0.5 to 0.5 that depends on every bit of `frame`.
fn noise(frame: usize) -> f32 {
    let mixed = (frame as u32).wrapping_add(1).wrapping_mul(0x9E37_79B9);
    ((mixed ^ (mixed >> 15)) >> 16) as f32 / 65_536.0 - 0.5
}

/// A mono WAV file of 16-bit frames at 48 kHz.
fn wav16(frames: impl ExactSizeIterator<Item = i16>) -> Vec<u8> {
    let data: Vec<u8> = frames.flat_map(i16::to_le_bytes).collect();
    let rate = 48_000_u32;
    let mut file = b"RIFF".to_vec();
    file.extend((36 + data.len() as u32).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16_u32.to_le_bytes());
    file.extend([1, 0, 1, 0]);
    file.extend(rate.to_le_bytes());
    file.extend((rate * 2).to_le_bytes());
    file.extend([2, 0, 16, 0]);
    file.extend(b"data");
    file.extend((data.len() as u32).to_le_bytes());
    file.extend(data);
    file
}

impl SampleSource for Disk {
    type Reader<'a> = Cursor<Vec<u8>>;
    type Error = NoFile;

    fn open(&self, path: &Text) -> Result<Cursor<Vec<u8>>, NoFile> {
        let lock = |list: &Mutex<Vec<&str>>| {
            let list = list.lock();
            list.iter().any(|name| name.as_bytes() == path.as_bytes())
        };
        if lock(&self.gone) {
            return Err(NoFile);
        }
        let length = if lock(&self.short) {
            LENGTH / 2
        } else {
            LENGTH
        };
        let file = match path.as_bytes() {
            b"noise.wav" => wav((0..length).map(noise)),
            b"short16.wav" => wav16((0..length).map(|i| (noise(i + 7) * 60_000.0) as i16)),
            b"ramp.wav" => wav((0..length).map(|i| i as f32 / 100_000.0)),
            b"c5.wav" => wav((0..length).map(|_| 0.5)),
            #[cfg(feature = "decode-flac")]
            b"noise.flac" => {
                let frames: Vec<i16> = (0..length).map(|i| (noise(i) * 60_000.0) as i16).collect();
                let audio = AudioBuf::from_mono(SampleRate::HZ_48000, &frames);
                tutti_flac::encode(&audio).map_err(|_| NoFile)?
            }
            #[cfg(feature = "decode-vorbis")]
            b"noise.ogg" => {
                let frames: Vec<f32> = (0..length).map(noise).collect();
                let audio = AudioBuf::from_mono(SampleRate::HZ_48000, &frames);
                let quality = tutti_vorbis::Quality::new(0.5).ok_or(NoFile)?;
                tutti_vorbis::encode(&audio, quality).map_err(|_| NoFile)?
            }
            _ => return Err(NoFile),
        };
        Ok(Cursor::new(file))
    }
}

fn parsed(text: &str) -> tutti_sfz_file::Sfz {
    tutti_sfz_file::parse(text.as_bytes(), &mut NoIncludes, &Limits::default()).expect("parses")
}

fn whole<F: Float>(text: &str) -> Arc<LoadedSfz<F>> {
    let load = LoadSfz::new(parsed(text), Disk::default());
    load.run().expect("an instrument")
}

fn streamed<F: Float>(text: &str, disk: &Disk) -> Arc<LoadedSfz<F>> {
    let load = LoadSfz::new(parsed(text), disk.clone()).streamed(StreamSettings::default());
    let loaded = load.run().expect("an instrument");
    assert_eq!(loaded.bank().whole(), [], "{text}");
    loaded
}

fn render(mode: RenderMode) -> RenderConfig {
    let block = MaxBlock::new(Samples::new(8_192)).expect("a block");
    RenderConfig::new(SampleRate::HZ_48000, block, mode)
}

/// A node with its work, if it has one to run, rendering in blocks.
struct Played<F: Float> {
    rig: NodeRig<F>,
    events: EventInput,
    /// The level control input, which nothing feeds: a node skips no block with sound there.
    level: AudioInput,
    outputs: Vec<AudioOutput>,
    controls: SfzControls<F>,
    work: Option<Box<dyn BackgroundWork>>,
    /// What failed in the work, or was reported by the node.
    failures: Vec<WorkError>,
    /// What the node reports, if it reports by itself.
    errors: Option<ErrorReceiver>,
    offline: bool,
    frame: usize,
}

impl<F: Float + tutti_dsp_sample::SamplePoint<F> + Into<f64>> Played<F> {
    fn over(node: &mut SfzNode<F>, controls: SfzControls<F>, mode: RenderMode) -> Self {
        let config = render(mode);
        let mut collector = Collector::new();
        let mut cx = PrepareContext::new(&config, &mut collector);
        let (declaration, processor) = node.prepare(&mut cx).expect("the node prepares");
        let errors = cx.take_error_receiver();
        let rig = NodeRig::new(declaration, processor, config).expect("a rig");
        Self {
            errors,
            ..Self::on(rig, controls, mode)
        }
    }

    fn on(rig: NodeRig<F>, controls: SfzControls<F>, mode: RenderMode) -> Self {
        let declaration = rig.declaration();
        let [events] = declaration.event_inputs().indices().expect("one input");
        let [level] = declaration.audio_inputs().indices().expect("one input");
        let outputs = declaration
            .audio_outputs()
            .iter()
            .map(|(port, _)| port)
            .collect();
        Self {
            rig,
            events,
            level,
            outputs,
            controls,
            work: None,
            failures: Vec::new(),
            errors: None,
            offline: mode == RenderMode::Offline,
            frame: 0,
        }
    }

    fn new(loaded: Arc<LoadedSfz<F>>, config: SfzConfig) -> Self {
        let (mut node, controls) = SfzNode::new(loaded, config);
        Self::over(&mut node, controls, RenderMode::Realtime)
    }

    /// With the node's work, which is then run before each block.
    fn fed(loaded: Arc<LoadedSfz<F>>, config: SfzConfig) -> Self {
        let (mut node, controls) = SfzNode::new(loaded, config);
        let mut played = Self::over(&mut node, controls, RenderMode::Realtime);
        played.work = node.take_work();
        assert!(played.work.is_some());
        assert!(node.take_work().is_none(), "once for each prepare");
        played
    }

    /// Runs the work until it has nothing to do without the node.
    fn feed(&mut self) {
        if let Some(work) = &mut self.work {
            self.failures.extend(serve(work.as_mut()));
        }
    }

    /// The left channel of each output over the next `length` frames, one block, given those of
    /// `events`, whose frames count from the node's first, that fall in it. A live node renders
    /// under `allocates_nothing`.
    fn block(&mut self, length: usize, events: &[Timed<Ump>]) -> Vec<Vec<f64>> {
        let slots = self.rig.event_input_mut(self.events);
        slots.clear();
        let mut slots = slots.events_mut(Samples::new(length));
        for event in events {
            let at = event.offset.get();
            if (self.frame..self.frame + length).contains(&at) {
                let offset = Samples::new(at - self.frame);
                slots
                    .push(Timed {
                        offset,
                        value: event.value,
                    })
                    .expect("room for the block's events");
            }
        }
        self.rig.silence_audio_input(self.level);
        let output = OutputFrame::new(
            Frame::new(self.frame as u64),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        let rig = &mut self.rig;
        let mut run = || rig.run(Samples::new(length), output).expect("a block");
        if self.offline {
            run();
        } else {
            allocates_nothing(run);
        }
        if let Some(errors) = &self.errors {
            self.failures.extend(errors.take_errors());
        }
        self.frame += length;
        self.outputs
            .iter()
            .map(|&port| {
                let planes = self.rig.audio_output(port);
                planes.plane(0)[..length]
                    .iter()
                    .map(|&y| y.into())
                    .collect()
            })
            .collect()
    }

    /// The first output over the next `frames` frames in blocks of `block`, the work run
    /// before each.
    fn play(&mut self, block: usize, frames: usize, events: &[Timed<Ump>]) -> Vec<f64> {
        let mut out = Vec::with_capacity(frames);
        let end = self.frame + frames;
        while self.frame < end {
            self.feed();
            let mut buses = self.block(block.min(end - self.frame), events);
            out.append(&mut buses.swap_remove(0));
        }
        out
    }

    /// As [`play`](Self::play), with the work left alone.
    fn play_unfed(&mut self, block: usize, frames: usize, events: &[Timed<Ump>]) -> Vec<f64> {
        let work = self.work.take();
        let out = self.play(block, frames, events);
        self.work = work;
        out
    }

    fn missing(&self) -> u64 {
        self.controls.losses().missing.get() as u64
    }
}

#[track_caller]
fn same(streamed: &[f64], whole: &[f64], what: &str) {
    assert_eq!(streamed.len(), whole.len(), "{what}");
    let differs = streamed
        .iter()
        .zip(whole)
        .position(|(a, b)| a.to_bits() != b.to_bits());
    if let Some(at) = differs {
        panic!("{what}: {} for {} at frame {at}", streamed[at], whole[at]);
    }
    assert!(whole.iter().any(|&y| y != 0.0), "{what}: silence");
}

/// A region of `opcodes` over the keys an octave up from 60.
fn region(opcodes: &str) -> String {
    format!("<region> lokey=60 hikey=72 pitch_keycenter=60 amp_veltrack=0 pan_law=mma {opcodes}")
}

/// Starts, loops of each kind, both directions, both interpolations and a 16-bit file, at three
/// pitches and in blocks of several lengths, on both graph floats.
#[test]
fn streamed_is_whole_bit_for_bit() {
    fn case<F: Float + tutti_dsp_sample::SamplePoint<F> + Into<f64>>(
        opcodes: &str,
        key: u8,
        block: usize,
    ) {
        let text = region(opcodes);
        let what = format!("{opcodes}, key {key}, blocks of {block}");
        let disk = Disk::default();
        let frames = if block == 1 { 9_000 } else { 40_000 };
        let events = [
            on(0, key),
            off(if block == 1 { 7_000 } else { 30_000 }, key),
        ];
        let mut live = Played::<F>::fed(streamed(&text, &disk), SfzConfig::default());
        let mut reference = Played::<F>::new(whole(&text), SfzConfig::default());
        same(
            &live.play(block, frames, &events),
            &reference.play(block, frames, &events),
            &what,
        );
        assert_eq!(live.missing(), 0, "{what}");
    }
    let cases = [
        "sample=noise.wav",
        "sample=noise.wav offset=30000 ampeg_release=0.1",
        "sample=noise.wav direction=reverse",
        "sample=noise.wav loop_mode=loop_continuous loop_start=20000 loop_end=33000",
        "sample=noise.wav loop_mode=loop_sustain loop_start=100 loop_end=9000 ampeg_release=1",
        "sample=noise.wav loop_mode=loop_continuous loop_start=50000 loop_end=51000 loop_count=20",
        "sample=noise.wav sample_quality=5",
        "sample=short16.wav",
    ];
    for opcodes in cases {
        for key in [60, 67, 72] {
            case::<f64>(opcodes, key, 4_096);
        }
        case::<f64>(opcodes, 67, 64);
        case::<f32>(opcodes, 67, 512);
    }
    case::<f64>(cases[0], 72, 1);
}

/// A compressed file is read a page at a time too, by two voices at places far apart in it,
/// which take turns at its one reader.
#[cfg(any(feature = "decode-flac", feature = "decode-vorbis"))]
#[test]
fn a_compressed_file_is_whole_bit_for_bit_at_two_places() {
    let files = [
        #[cfg(feature = "decode-flac")]
        "noise.flac",
        #[cfg(feature = "decode-vorbis")]
        "noise.ogg",
    ];
    for file in files {
        let text = format!(
            "<global> amp_veltrack=0 pan_law=mma <region> key=60 pitch_keycenter=60 sample={file} \
             <region> key=62 pitch_keycenter=62 sample={file} offset=48000"
        );
        let disk = Disk::default();
        let events = [on(0, 60), on(0, 62)];
        let mut live = Played::<f64>::fed(streamed(&text, &disk), SfzConfig::default());
        let mut reference = Played::<f64>::new(whole(&text), SfzConfig::default());
        same(
            &live.play(512, 44_000, &events),
            &reference.play(512, 44_000, &events),
            file,
        );
        assert_eq!(live.missing(), 0, "{file}");
    }
}

/// With the feeder never run a note sounds from its first frame for the lead, at the highest key
/// and bend the region has, and then silence, counted.
#[test]
fn a_note_sounds_its_lead_with_no_feeder_and_then_silence() {
    let text = region("sample=noise.wav bend_up=200");
    let disk = Disk::default();
    let events = [on(0, 72), crate::support::midi1(0, bend_up())];
    let mut live = Played::<f64>::new(streamed(&text, &disk), SfzConfig::default());
    let mut reference = Played::<f64>::new(whole(&text), SfzConfig::default());
    same(
        &live.play(64, LEAD, &events),
        &reference.play(64, LEAD, &events),
        "the lead",
    );
    assert_eq!(live.missing(), 0);
    let later = live.play(64, 4 * LEAD, &events);
    reference.play(64, 4 * LEAD, &events);
    assert!(later[2 * LEAD..].iter().all(|&y| y == 0.0));
    assert!(live.missing() >= 2 * LEAD as u64, "{}", live.missing());
}

fn bend_up() -> tutti_ump::midi1::channel_voice::Message {
    tutti_ump::midi1::channel_voice::Message::PitchBend(tutti_ump::midi1::U14::MAX)
}

/// The largest step between two frames of `out`.
fn largest_step(out: &[f64]) -> f64 {
    out.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f64::max)
}

/// A constant sample, so that every step in the output is the node's: a page that is late slides
/// to silence and fades back in, a sixty-fourth a frame, and the frames of the slide and of the
/// silence are counted.
#[test]
fn a_late_page_is_counted_and_does_not_click() {
    let text = region("sample=c5.wav");
    let disk = Disk::default();
    let events = [on(0, 60)];
    let mut live = Played::<f64>::fed(streamed(&text, &disk), SfzConfig::default());
    let mut out = live.play(256, 2 * LEAD, &events);
    out.extend(live.play_unfed(256, 8 * LEAD, &events));
    assert_eq!(out.last(), Some(&0.0), "the window ran out");
    out.extend(live.play(256, 2 * LEAD, &events));
    let full = level(0.5);
    let late = out[LEAD..].iter().filter(|&&y| (y - full).abs() > 1e-9);
    let (late, missing) = (late.count() as u64, live.missing());
    assert!(missing > 0);
    // The 64 frames of the fade back in are short of full and are not missing.
    assert!((missing..=missing + 64).contains(&late), "{late} {missing}");
    assert!(largest_step(&out[64..]) <= full / 64.0 + 1e-9);
    assert!((out[out.len() - 1] - full).abs() < 1e-9);
}

/// A voice keeps its time through a gap: what follows is what the whole instrument gives at the
/// same frames, and its release lands where it would.
#[test]
fn a_late_voice_keeps_its_time() {
    let text = region("sample=noise.wav ampeg_release=0.1");
    let disk = Disk::default();
    let events = [on(0, 67), off(40_000, 67)];
    let mut live = Played::<f64>::fed(streamed(&text, &disk), SfzConfig::default());
    let mut reference = Played::<f64>::new(whole(&text), SfzConfig::default());
    live.play(256, 2 * LEAD, &events);
    reference.play(256, 2 * LEAD, &events);
    live.play_unfed(256, 4 * LEAD, &events);
    reference.play(256, 4 * LEAD, &events);
    assert!(live.missing() > 0);
    // One block for the pages to arrive and 64 frames to fade back in.
    live.play(256, 512, &events);
    reference.play(256, 512, &events);
    same(
        &live.play(256, 20_000, &events),
        &reference.play(256, 20_000, &events),
        "after the gap",
    );
}

/// A note of a streamed instrument goes on from its file after another instrument, of another
/// format, is set, and the new one's notes come from theirs.
#[test]
fn an_old_note_outlives_a_set() {
    let first = region("sample=noise.wav");
    let second = region("sample=short16.wav");
    let disk = Disk::default();
    let events = [on(0, 67), on(3 * LEAD as u64, 60)];
    let old = streamed(&first, &disk);
    let mut live = Played::<f64>::fed(Arc::clone(&old), SfzConfig::default());
    let mut reference = Played::<f64>::new(whole(&first), SfzConfig::default());
    live.play(256, 2 * LEAD, &events);
    reference.play(256, 2 * LEAD, &events);
    live.controls.set(streamed(&second, &disk));
    reference.controls.set(whole(&second));
    same(
        &live.play(256, 8 * LEAD, &events),
        &reference.play(256, 8 * LEAD, &events),
        "both files",
    );
    let over = [
        on(0, 67),
        on(3 * LEAD as u64, 60),
        off(12 * LEAD as u64, 67),
    ];
    same(
        &live.play(256, 3 * LEAD, &over),
        &reference.play(256, 3 * LEAD, &over),
        "the old note's end",
    );
    // The file is let go once its last voice has ended, its recordings with it.
    live.feed();
    live.block(1, &[]);
    live.feed();
    assert_eq!(Arc::strong_count(&old), 1);
    assert_eq!(live.missing(), 0);
}

/// A node prepared offline reads for itself: with blocks longer than a voice's lead, and no
/// feeder of the app's, it renders what the whole instrument renders, and nothing is late.
#[test]
fn an_offline_render_is_never_late() {
    let text = region("sample=noise.wav ampeg_release=0.1");
    let other = region("sample=short16.wav");
    let disk = Disk::default();
    let events = [on(100, 72), off(30_000, 72), on(33_000, 60)];
    let (_, controls) = SfzNode::new(streamed::<f64>(&text, &disk), SfzConfig::default());
    let (mut node, fork) = controls.fork();
    let mut offline = Played::over(&mut node, fork, RenderMode::Offline);
    let (mut node, controls) = SfzNode::new(whole::<f64>(&text), SfzConfig::default());
    let mut reference = Played::over(&mut node, controls, RenderMode::Offline);
    let rendered = |offline: &mut Played<f64>, reference: &mut Played<f64>, what| {
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for _ in 0..4 {
            a.append(&mut offline.block(8_192, &events)[0]);
            b.append(&mut reference.block(8_192, &events)[0]);
        }
        same(&a, &b, what);
    };
    rendered(&mut offline, &mut reference, "offline");
    offline.controls.set(streamed(&other, &disk));
    reference.controls.set(whole(&other));
    rendered(&mut offline, &mut reference, "offline, set again");
    assert_eq!(offline.missing(), 0);
}

/// A processor dropped while a voice sounds an instrument that another has replaced: the work
/// lets the old one go before it is done, and has no page buffer left.
#[test]
fn a_dropped_processor_leaves_the_work_nothing() {
    let old = streamed(&region("sample=noise.wav"), &Disk::default());
    let disk = Disk::default();
    let mut live = Played::<f64>::fed(Arc::clone(&old), SfzConfig::default());
    live.play(256, 2 * LEAD, &[on(0, 67)]);
    live.controls
        .set(streamed(&region("sample=short16.wav"), &disk));
    live.play(256, 512, &[]);
    assert!(Arc::strong_count(&old) > 1, "a voice sounds it");
    assert!(live.controls.page_bytes() > 0);

    let mut work = live.work.take().expect("a work");
    let controls = live.controls;
    drop(live.rig);
    let (notifiers, _tick) = Notifiers::new();
    let (notifier, _listener) = notifiers.notifier();
    let mut cx = WorkContext::new(Frame::ZERO, &notifier);
    for _ in 0..4 {
        if work.due(&mut cx) == Due::Done {
            break;
        }
        work.step(&mut cx).expect("nothing fails");
    }
    assert_eq!(work.due(&mut cx), Due::Done);
    assert_eq!(Arc::strong_count(&old), 1);
    assert_eq!(controls.page_bytes(), 0);
}

/// Three files on an output each: one that no longer opens and one rewritten shorter are named
/// and fall silent past what is in memory, and the third sounds as it does whole.
#[test]
fn a_bad_file_silences_only_its_own_voices() {
    let text = "<region> key=60 sample=noise.wav output=0
                <region> key=61 sample=ramp.wav output=1
                <region> key=62 sample=c5.wav output=2";
    let config = SfzConfig {
        outputs: Outputs::new(3).expect("three"),
        ..SfzConfig::default()
    };
    let disk = Disk::default();
    let events = [on(0, 60), on(0, 61), on(0, 62)];
    let mut live = Played::<f64>::fed(streamed(text, &disk), config.clone());
    let mut reference = Played::<f64>::new(whole(text), config);
    let lock = |list: &Mutex<Vec<&'static str>>, name| list.lock().push(name);
    lock(&disk.gone, "ramp.wav");
    lock(&disk.short, "c5.wav");
    let (mut a, mut b) = (vec![Vec::new(); 3], vec![Vec::new(); 3]);
    for _ in 0..100 {
        live.feed();
        for (all, part) in a.iter_mut().zip(live.block(256, &events)) {
            all.extend(part);
        }
        for (all, part) in b.iter_mut().zip(reference.block(256, &events)) {
            all.extend(part);
        }
    }
    same(&a[0], &b[0], "the good file");
    for (bad, whole) in a.iter().zip(&b).skip(1) {
        assert_eq!(bad[..LEAD], whole[..LEAD]);
        assert_eq!(bad.last(), Some(&0.0));
    }
    assert!(live.missing() > 0);
    // Each failure once, with the recording's path and how it failed.
    let mut faults: Vec<_> = live
        .failures
        .iter()
        .map(|error| {
            let fault = error.get_ref().downcast_ref::<Fault<OpenSampleError>>();
            let changed = matches!(fault, Some(Fault::Source(OpenSampleError::Changed)));
            let source = matches!(fault, Some(Fault::Source(OpenSampleError::Source(_))));
            (error.name().expect("a path").to_owned(), changed, source)
        })
        .collect();
    faults.sort();
    assert_eq!(
        faults,
        [
            ("c5.wav".to_owned(), true, false),
            ("ramp.wav".to_owned(), false, true)
        ]
    );

    // Asked to, the work opens them again, and each fails and is named once more.
    live.failures.clear();
    live.controls.retry();
    live.feed();
    live.play(256, 512, &events);
    assert_eq!(live.failures.len(), 2, "{:?}", live.failures);
}

/// A node that has nothing to sound still takes the work's swaps, so the pages of an ended
/// note come back.
#[test]
fn an_idle_node_gives_its_pages_back() {
    let text = region("sample=noise.wav");
    let disk = Disk::default();
    let events = [on(0, 60), off(2 * LEAD as u64, 60)];
    let mut live = Played::<f64>::fed(streamed(&text, &disk), SfzConfig::default());
    live.rig.honour_idle(true);
    live.play(256, 2 * LEAD, &events);
    assert!(live.controls.page_bytes() > 0);
    live.play(256, 4 * LEAD, &events);
    assert_eq!(live.controls.page_bytes(), 0);
}

/// A lead too long to count keeps all of a sample, and the feeder reads nothing.
#[test]
fn a_lead_too_long_to_count_reads_nothing() {
    let text = region("sample=noise.wav");
    let settings = StreamSettings {
        lead: Lead::new(Seconds::new(1e300)).expect("a lead"),
        ..StreamSettings::default()
    };
    let load = LoadSfz::new(parsed(&text), Disk::default()).streamed(settings);
    let loaded: Arc<LoadedSfz<f64>> = load.run().expect("an instrument");
    let mut live = Played::fed(loaded, SfzConfig::default());
    let mut reference = Played::<f64>::new(whole(&text), SfzConfig::default());
    let events = [on(0, 67)];
    same(
        &live.play(256, 2 * LEAD, &events),
        &reference.play(256, 2 * LEAD, &events),
        "kept whole",
    );
    live.feed();
    assert_eq!(live.controls.page_bytes(), 0);
}

/// The work on a thread of its own while the node renders: whatever each finds of the other,
/// the output is a constant sample's and never steps by more than a slide does, and what is late
/// is counted.
#[test]
fn a_work_on_its_own_thread_never_makes_the_node_click() {
    let text = region(
        "sample=c5.wav loop_mode=loop_continuous loop_start=1000 loop_end=90000 ampeg_attack=0.01",
    );
    let disk = Disk::default();
    let events = [on(0, 60), on(1_000, 64), on(2_000, 67), on(3_000, 72)];
    let mut live = Played::<f64>::fed(streamed(&text, &disk), SfzConfig::default());
    let mut work = live.work.take().expect("a work");
    let done = AtomicBool::new(false);
    let out = std::thread::scope(|scope| {
        scope.spawn(|| {
            let (notifiers, _tick) = Notifiers::new();
            let (notifier, _listener) = notifiers.notifier();
            let mut cx = WorkContext::new(Frame::ZERO, &notifier);
            // Bounded, so that a render that fails does not leave it running.
            for _ in 0..100_000_000_u64 {
                if done.load(Ordering::Acquire) {
                    break;
                }
                if matches!(work.due(&mut cx), Due::Now { .. }) {
                    work.step(&mut cx).expect("files that read");
                } else {
                    std::thread::yield_now();
                }
            }
        });
        let out = live.play(128, 100_000, &events);
        done.store(true, Ordering::Release);
        out
    });
    // Four voices that step by a sixty-fourth of their level each at most, or by less as they
    // start: a voice cut to silence would step by all of it.
    let step = largest_step(&out);
    assert!(
        step <= level(0.5) * 4.0 * (1.0 / 64.0 + 1.0 / 480.0),
        "{step}"
    );
    assert!(out.iter().all(|&y| y >= 0.0));
    assert!(out.iter().any(|&y| y > 0.0));
}

/// Whether `listener`'s notifier has raised since this last said so.
fn woken(listener: &mut Listener) -> bool {
    let mut cx = Context::from_waker(Waker::noop());
    pin!(listener.notified()).poll(&mut cx).is_ready()
}

/// The node wakes its work when a note starts to read and when its controls ask for a retry, and
/// the work then says it is due at once, within the lead. With all read it waits to be woken,
/// and once the processor is gone it is done.
#[test]
fn the_work_is_due_when_it_is_woken() {
    let text = region("sample=noise.wav");
    let disk = Disk::default();
    let (notifiers, _tick) = Notifiers::new();
    let set = notifiers.handle();
    let (mut node, controls) = SfzNode::new(streamed::<f64>(&text, &disk), SfzConfig::default());
    let config = render(RenderMode::Realtime);
    let mut collector = Collector::new();
    let mut cx = PrepareContext::new(&config, &mut collector).with_notifiers(&set);
    let (declaration, processor) = node.prepare(&mut cx).expect("the node prepares");
    let (_, mut listener) = cx.into_notifier().expect("the node asks for its notifier");
    let rig = NodeRig::new(declaration, processor, config).expect("a rig");
    let mut live = Played::on(rig, controls, RenderMode::Realtime);
    let mut work = node.take_work().expect("a work");

    let (notifier, _other) = set.notifier();
    let mut cx = WorkContext::new(Frame::ZERO, &notifier);
    serve(work.as_mut());
    woken(&mut listener);
    live.block(256, &[]);
    assert!(!woken(&mut listener), "a silent block sends nothing");

    live.block(256, &[on(256, 60)]);
    assert!(woken(&mut listener), "a note starts to read");
    // Before its first step it cannot say how long the pages last, so it is the most urgent.
    let at_once = |seconds| Due::Now {
        time_left: Seconds::new(seconds),
    };
    assert_eq!(work.due(&mut cx), at_once(0.0));
    serve(work.as_mut());
    assert!(matches!(
        work.due(&mut cx),
        Due::After {
            time_left: None,
            ..
        }
    ));

    woken(&mut listener);
    live.controls.retry();
    assert!(woken(&mut listener), "a retry");
    // All is read, so the pages last the lead.
    assert_eq!(work.due(&mut cx), at_once(0.1));

    drop(live);
    work.step(&mut cx).expect("nothing fails");
    assert_eq!(work.due(&mut cx), Due::Done);
}

/// An offline render of an instrument whose file fails says so once, with the file's name, as a
/// live one does.
#[test]
fn an_offline_render_says_that_a_file_failed() {
    let disk = Disk::default();
    let loaded = streamed::<f64>(&region("sample=noise.wav"), &disk);
    // The file goes between the load and the render, as when a drive is pulled.
    disk.gone.lock().push("noise.wav");
    let (mut node, controls) = SfzNode::new(loaded, SfzConfig::default());
    let mut offline = Played::over(&mut node, controls, RenderMode::Offline);
    offline.play(256, 40_000, &[on(0, 60)]);
    let [failure] = offline.failures.as_slice() else {
        panic!("one failure was expected: {:?}", offline.failures);
    };
    let name = failure.name().expect("the file's name");
    assert_eq!(name, "noise.wav");
    assert!(
        failure.get_ref().is::<Fault<OpenSampleError>>(),
        "{failure}"
    );
}
