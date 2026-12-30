//! A streamed bank: the node with its work renders what the node renders of the same bank
//! loaded whole. The banks are generated, and no test waits on a clock: it runs the work and
//! renders by turns.

use std::future::Future;
use std::io::{self, Cursor};
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Waker};

use arc_lend::Collector;
use tutti_buffers::{Float, MaxBlock};
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::tutti_rt_notify::{Listener, Notifiers};
use tutti_graph_node::{
    Alignment, Arrival, AudioInput, AudioOutput, BackgroundWork, Due, ErrorReceiver, EventInput,
    Node, OutputFrame, PrepareContext, RenderConfig, RenderMode, WorkContext, WorkError,
};
use tutti_nodes_contract::allocates_nothing;
use tutti_nodes_soundfont::{
    Fault, OpenSampleError, SoundFontControls, SoundFontInstrument, StreamSettings,
    soundfont_instrument,
};
use tutti_soundfont::{Bank, BankLoader};
use tutti_soundfont_file_testing as testing;
use tutti_soundfont_file_testing::{Generator, Sample, amount};
use tutti_ump::Ump;
use tutti_units::{Frame, SampleRate, Samples, Seconds};
use tutti_voice_allocation::VoiceConfig;

use crate::support::{PAN, config, control, off, on, preset, serve, zone};

/// The frames of each sample.
const LENGTH: usize = 150_000;

/// Frames a note of the default lead has in memory, at its sample's own pitch or above.
const LEAD: usize = 4_800;

const MODES: u16 = 54;

/// The samples of a bank here: noise, other noise, the two linked as a pair, and a constant.
const NOISE: i16 = 0;
const RIGHT: i16 = 1;
const CONSTANT: i16 = 2;

/// A point that depends on every bit of `at`.
fn noise(at: usize) -> i16 {
    let mixed = (at as u32).wrapping_add(1).wrapping_mul(0x9E37_79B9);
    (((mixed ^ (mixed >> 15)) >> 16) as i32 - 32_768) as i16 / 2
}

/// The bytes of a bank of one preset of `zones`, with 24-bit points where `wide`. The first two
/// samples are a linked pair.
fn file(zones: Vec<testing::Zone>, wide: bool) -> Vec<u8> {
    let blocks: [Vec<i16>; 3] = [
        (0..LENGTH).map(noise).collect(),
        (0..LENGTH).map(|at| noise(at + 977)).collect(),
        vec![16_384; LENGTH],
    ];
    let links = [(1, 4), (0, 2), (0, 1)];
    let mut points = Vec::new();
    let mut samples = Vec::new();
    for (block, (link, kind)) in blocks.into_iter().zip(links) {
        let start = points.len() as u32;
        samples.push(Sample {
            points: [start, start + LENGTH as u32, start + 5_000, start + 90_000],
            rate: 48_000,
            link,
            kind,
            ..Sample::default()
        });
        points.extend(block);
        points.extend([0; 46]);
    }
    testing::Bank {
        sm24: wide.then(|| (0..points.len()).map(|at| (at * 31 % 251) as u8).collect()),
        smpl: Some(
            points
                .iter()
                .flat_map(|point| point.to_le_bytes())
                .collect(),
        ),
        presets: vec![preset(0, 0, 0)],
        instruments: vec![testing::Instrument {
            name: "instrument",
            zones,
        }],
        samples,
        ..testing::Bank::default()
    }
    .bytes()
}

/// A zone over every key of the sample `of`, played once unless `more` loops it.
fn every(of: i16, more: &[Generator]) -> testing::Zone {
    let mut generators = vec![amount(MODES, 0)];
    generators.extend_from_slice(more);
    zone((0, 127), of, &generators)
}

/// The file of a bank, which a test can take away.
#[derive(Clone)]
struct Disk {
    bytes: Arc<[u8]>,
    gone: Arc<AtomicBool>,
}

impl Disk {
    fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes: bytes.into(),
            gone: Arc::default(),
        }
    }

    fn whole(&self) -> Arc<Bank> {
        let bank = BankLoader::new(self.bytes.to_vec()).run();
        Arc::new(bank.expect("a bank"))
    }

    fn streamed(&self) -> Arc<Bank> {
        let disk = self.clone();
        let open = move || {
            if disk.gone.load(Ordering::Relaxed) {
                return Err(io::Error::from(io::ErrorKind::NotFound));
            }
            Ok(Cursor::new(Arc::clone(&disk.bytes)))
        };
        let bank = BankLoader::streamed(open, StreamSettings::default()).run();
        let bank = bank.expect("a bank");
        assert!(bank.stream_settings().is_some());
        Arc::new(bank)
    }
}

fn render(mode: RenderMode) -> RenderConfig {
    let block = MaxBlock::new(Samples::new(8_192)).expect("a block");
    RenderConfig::new(SampleRate::HZ_48000, block, mode)
}

/// A node with its work, if it has one to run, rendering in blocks.
struct Played<F: Float> {
    rig: NodeRig<F>,
    events: EventInput,
    level: AudioInput,
    notes: AudioOutput,
    controls: SoundFontControls,
    work: Option<Box<dyn BackgroundWork>>,
    /// What failed in the work, or was reported by the node.
    failures: Vec<WorkError>,
    /// What the node reports, if it reports by itself.
    errors: Option<ErrorReceiver>,
    offline: bool,
    frame: usize,
}

type Planes = [Vec<f64>; 2];

impl<F: Float + Into<f64>> Played<F> {
    fn over(node: &mut SoundFontInstrument, controls: SoundFontControls, mode: RenderMode) -> Self {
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

    fn on(rig: NodeRig<F>, controls: SoundFontControls, mode: RenderMode) -> Self {
        let declaration = rig.declaration();
        let [events] = declaration.event_inputs().indices().expect("one input");
        let [level] = declaration.audio_inputs().indices().expect("one input");
        let notes = declaration
            .audio_outputs()
            .iter()
            .next()
            .expect("outputs")
            .0;
        Self {
            rig,
            events,
            level,
            notes,
            controls,
            work: None,
            failures: Vec::new(),
            errors: None,
            offline: mode == RenderMode::Offline,
            frame: 0,
        }
    }

    fn new(bank: Arc<Bank>, voices: usize) -> Self {
        let rules = VoiceConfig::poly(voices.try_into().expect("voices"));
        let (mut node, controls) = soundfont_instrument(config(rules), bank);
        Self::over(&mut node, controls, RenderMode::Realtime)
    }

    /// With the node's work, which is then run before each block.
    fn fed(bank: Arc<Bank>, voices: usize) -> Self {
        let rules = VoiceConfig::poly(voices.try_into().expect("voices"));
        let (mut node, controls) = soundfont_instrument(config(rules), bank);
        let mut played = Self::over(&mut node, controls, RenderMode::Realtime);
        played.work = Node::<F>::take_work(&mut node);
        assert!(played.work.is_some());
        assert!(
            Node::<F>::take_work(&mut node).is_none(),
            "once for each prepare"
        );
        played
    }

    /// Runs the work until it has nothing to do without the node.
    fn feed(&mut self) {
        if let Some(work) = &mut self.work {
            self.failures.extend(serve(work.as_mut()));
        }
    }

    /// The left and right of the notes over the next `length` frames, one block, given those of
    /// `events` that fall in it. A live node renders under `allocates_nothing`.
    fn block(&mut self, length: usize, events: &[Timed<Ump>]) -> Planes {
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
        let planes = self.rig.audio_output(self.notes);
        core::array::from_fn(|side| {
            let plane = &planes.plane(side)[..length];
            plane.iter().map(|&y| y.into()).collect()
        })
    }

    /// The next `frames` frames in blocks of `block`, the work run before each.
    fn play(&mut self, block: usize, frames: usize, events: &[Timed<Ump>]) -> Planes {
        let mut out: Planes = Default::default();
        let end = self.frame + frames;
        while self.frame < end {
            self.feed();
            let planes = self.block(block.min(end - self.frame), events);
            for (all, part) in out.iter_mut().zip(planes) {
                all.extend(part);
            }
        }
        out
    }

    /// As [`play`](Self::play), with the work left alone.
    fn play_unfed(&mut self, block: usize, frames: usize, events: &[Timed<Ump>]) -> Planes {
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
fn same(streamed: &Planes, whole: &Planes, what: &str) {
    for (side, (streamed, whole)) in streamed.iter().zip(whole).enumerate() {
        assert_eq!(streamed.len(), whole.len(), "{what}");
        let differs = streamed
            .iter()
            .zip(whole)
            .position(|(a, b)| a.to_bits() != b.to_bits());
        if let Some(at) = differs {
            panic!(
                "{what}, side {side}: {} for {} at frame {at}",
                streamed[at], whole[at]
            );
        }
    }
    let sounds = whole.iter().flatten().any(|&y| y != 0.0);
    assert!(sounds, "{what}: silence");
}

/// Address offsets, both loops, a linked pair and 24-bit points, at three keys and in blocks of
/// several lengths, on both graph floats, with notes that take the voices of others.
#[test]
fn streamed_is_whole_bit_for_bit() {
    fn case<F: Float + Into<f64>>(bytes: &[u8], key: u8, block: usize, what: &str) {
        let what = format!("{what}, key {key}, blocks of {block}");
        let disk = Disk::new(bytes.to_vec());
        let frames = if block == 1 { 7_000 } else { 30_000 };
        let at = |frame: u64| if block == 1 { frame / 5 } else { frame };
        // Two voices: the third note takes the first one's, which fades from its pages.
        let events = [
            on(0, key, 100),
            on(at(9_000), key - 1, 100),
            on(at(20_000), key + 2, 127),
            off(at(25_000), key - 1),
        ];
        let mut live = Played::<F>::fed(disk.streamed(), 2);
        let mut reference = Played::<F>::new(disk.whole(), 2);
        same(
            &live.play(block, frames, &events),
            &reference.play(block, frames, &events),
            &what,
        );
        assert_eq!(live.missing(), 0, "{what}");
    }
    let pair = |mode| {
        vec![
            every(NOISE, &[amount(PAN, -500), amount(MODES, mode)]),
            every(RIGHT, &[amount(PAN, 500), amount(MODES, mode)]),
        ]
    };
    // Generators 0 and 4 move the start (§8.1.2).
    let cases = [
        ("played once", file(vec![every(NOISE, &[])], false)),
        (
            "from 40000",
            file(vec![every(NOISE, &[amount(4, 1), amount(0, 7_232)])], false),
        ),
        (
            "a loop",
            file(vec![every(NOISE, &[amount(MODES, 1)])], false),
        ),
        (
            "a loop until release",
            file(vec![every(NOISE, &[amount(MODES, 3)])], false),
        ),
        ("a pair", file(pair(1), false)),
        ("24-bit", file(pair(0), true)),
    ];
    for (what, bytes) in &cases {
        for key in [58, 67] {
            case::<f64>(bytes, key, 4_096, what);
        }
        case::<f64>(bytes, 67, 64, what);
        case::<f32>(bytes, 62, 512, what);
    }
    case::<f64>(&cases[2].1, 64, 1, "a loop");
}

/// With the work never run a note sounds from its first frame for the lead, and then silence,
/// counted on the node.
#[test]
fn a_note_sounds_its_lead_with_no_work_and_then_silence() {
    let disk = Disk::new(file(vec![every(NOISE, &[])], false));
    let events = [on(0, 72, 100), on(5 * LEAD as u64, 72, 100)];
    // One voice, which the second note takes: what both miss is counted.
    let mut live = Played::<f64>::new(disk.streamed(), 1);
    let mut reference = Played::<f64>::new(disk.whole(), 1);
    same(
        &live.play(64, LEAD, &events),
        &reference.play(64, LEAD, &events),
        "the lead",
    );
    assert_eq!(live.missing(), 0);
    let later = live.play(64, 4 * LEAD, &events);
    reference.play(64, 4 * LEAD, &events);
    assert!(later[0][2 * LEAD..].iter().all(|&y| y == 0.0));
    let first = live.missing();
    assert!(first >= 2 * LEAD as u64, "{first}");
    live.play(64, 5 * LEAD, &events);
    let both = live.missing();
    assert!(both >= first + 2 * LEAD as u64, "{first} {both}");
}

/// The largest step between two frames of `out`.
fn largest_step(out: &[f64]) -> f64 {
    out.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f64::max)
}

/// A constant sample, so that every step in the output is the node's: a page that is late slides
/// to silence and fades back in, a sixty-fourth a frame, and the voice keeps its time: what
/// follows is the whole bank's at the same frames.
#[test]
fn a_late_page_does_not_click_and_keeps_the_time() {
    let disk = Disk::new(file(vec![every(CONSTANT, &[amount(MODES, 1)])], false));
    // At the highest velocity no modulator turns the filter on (§8.4.2).
    let events = [on(0, 60, 127)];
    let mut live = Played::<f64>::fed(disk.streamed(), 8);
    let mut reference = Played::<f64>::new(disk.whole(), 8);
    let [mut out, _] = live.play(256, 2 * LEAD, &events);
    reference.play(256, 2 * LEAD, &events);
    out.extend(live.play_unfed(256, 16 * LEAD, &events)[0].iter());
    reference.play(256, 16 * LEAD, &events);
    assert_eq!(out.last(), Some(&0.0), "the window ran out");
    let missing = live.missing();
    assert!(missing > 0);
    // One block for the pages to arrive and 64 frames to fade back in.
    out.extend(live.play(256, 512, &events)[0].iter());
    reference.play(256, 512, &events);
    let back = live.play(256, 2 * LEAD, &events);
    same(&back, &reference.play(256, 2 * LEAD, &events), "after");
    out.extend(back[0].iter());
    let full = out[LEAD];
    assert!(full > 0.0);
    assert!(largest_step(&out[64..]) <= full / 64.0 + 1e-9);
}

/// A note of a streamed bank goes on from its file after another bank, of another format, is
/// set, and the new one's notes come from theirs. The work lets go of a bank no note sounds.
#[test]
fn an_old_note_outlives_a_set() {
    let first = Disk::new(file(vec![every(NOISE, &[])], false));
    let second = Disk::new(file(vec![every(RIGHT, &[])], true));
    let events = [on(0, 67, 100), on(3 * LEAD as u64, 60, 100)];
    let old = first.streamed();
    let mut live = Played::<f64>::fed(Arc::clone(&old), 8);
    let mut reference = Played::<f64>::new(first.whole(), 8);
    live.play(256, 2 * LEAD, &events);
    reference.play(256, 2 * LEAD, &events);
    live.controls.set(second.streamed());
    reference.controls.set(second.whole());
    same(
        &live.play(256, 8 * LEAD, &events),
        &reference.play(256, 8 * LEAD, &events),
        "both banks",
    );
    let over = [
        on(0, 67, 100),
        on(3 * LEAD as u64, 60, 100),
        off(12 * LEAD as u64, 67),
    ];
    same(
        &live.play(256, 8 * LEAD, &over),
        &reference.play(256, 8 * LEAD, &over),
        "the old note's end",
    );
    // The bank is let go once its last voice has ended, its file with it.
    live.feed();
    live.block(1, &[]);
    live.feed();
    assert_eq!(Arc::strong_count(&old), 1);
    assert_eq!(live.missing(), 0);
}

/// A node prepared offline reads for itself: with blocks longer than a voice's lead, and no
/// work to run, it renders what the whole bank renders, and nothing is late.
#[test]
fn an_offline_render_is_never_late() {
    let first = Disk::new(file(vec![every(NOISE, &[])], false));
    let second = Disk::new(file(vec![every(RIGHT, &[amount(MODES, 1)])], true));
    // Two octaves up, a block reads more of the sample than a voice has in memory.
    let events = [on(100, 84, 100), off(30_000, 84), on(33_000, 60, 100)];
    let offline = |bank| {
        let rules = VoiceConfig::poly(4.try_into().expect("voices"));
        let (mut node, controls) = soundfont_instrument(config(rules), bank);
        Played::<f64>::over(&mut node, controls, RenderMode::Offline)
    };
    let mut live = offline(first.streamed());
    let mut reference = offline(first.whole());
    let rendered = |live: &mut Played<f64>, reference: &mut Played<f64>, what| {
        let (mut a, mut b): (Planes, Planes) = Default::default();
        for _ in 0..4 {
            for (all, part) in a.iter_mut().zip(live.block(8_192, &events)) {
                all.extend(part);
            }
            for (all, part) in b.iter_mut().zip(reference.block(8_192, &events)) {
                all.extend(part);
            }
        }
        same(&a, &b, what);
    };
    rendered(&mut live, &mut reference, "offline");
    live.controls.set(second.streamed());
    reference.controls.set(second.whole());
    rendered(&mut live, &mut reference, "offline, set again");
    assert_eq!(live.missing(), 0);
}

/// A processor dropped while a voice sounds a bank that another has replaced: the work lets the
/// old one go before it is done, and has no page buffer left.
#[test]
fn a_dropped_processor_leaves_the_work_nothing() {
    let first = Disk::new(file(vec![every(NOISE, &[])], false));
    let second = Disk::new(file(vec![every(RIGHT, &[])], false));
    let old = first.streamed();
    let mut live = Played::<f64>::fed(Arc::clone(&old), 8);
    live.play(256, 2 * LEAD, &[on(0, 67, 100)]);
    live.controls.set(second.streamed());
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

/// Two banks sounding, a side each: the file of one no longer opens, so its note is named and
/// falls silent past what is in memory, and the other's sounds as it does whole.
#[test]
fn a_bad_file_silences_only_its_own_voices() {
    let bad = Disk::new(file(vec![every(NOISE, &[amount(PAN, -500)])], false));
    let good = Disk::new(file(vec![every(RIGHT, &[amount(PAN, 500)])], false));
    let events = [on(0, 60, 100), on(512, 64, 100)];
    let mut live = Played::<f64>::fed(bad.streamed(), 8);
    let mut reference = Played::<f64>::new(bad.whole(), 8);
    bad.gone.store(true, Ordering::Relaxed);
    let mut a = live.block(256, &events);
    let mut b = reference.block(256, &events);
    live.controls.set(good.streamed());
    reference.controls.set(good.whole());
    for (all, part) in a.iter_mut().zip(live.play(256, 40_000, &events)) {
        all.extend(part);
    }
    for (all, part) in b.iter_mut().zip(reference.play(256, 40_000, &events)) {
        all.extend(part);
    }
    assert_eq!(a[0][..LEAD], b[0][..LEAD]);
    assert_eq!(a[0].last(), Some(&0.0));
    assert!(b[0].last() != Some(&0.0));
    same(
        &[a[1].clone(), Vec::new()],
        &[b[1].clone(), Vec::new()],
        "the good bank",
    );
    assert!(live.missing() > 0);
    // Named once, with the sample's name and how it failed.
    let faults = |failures: &[WorkError]| -> Vec<(String, bool)> {
        failures
            .iter()
            .map(|error| {
                let fault = error.get_ref().downcast_ref::<Fault<OpenSampleError>>();
                let io = matches!(fault, Some(Fault::Source(OpenSampleError::Io(_))));
                (error.name().expect("a name").to_owned(), io)
            })
            .collect()
    };
    let name = Sample::default().name.to_owned();
    assert_eq!(faults(&live.failures), [(name.clone(), true)]);

    // Asked to, the work opens it again, and it fails and is named once more.
    live.failures.clear();
    live.controls.retry();
    live.feed();
    live.play(256, 512, &events);
    assert_eq!(faults(&live.failures), [(name, true)]);
}

/// A node that has nothing to sound still takes the work's swaps, so the pages of an ended
/// note come back.
#[test]
fn an_idle_node_gives_its_pages_back() {
    let disk = Disk::new(file(vec![every(NOISE, &[amount(MODES, 1)])], false));
    let events = [on(0, 60, 100), off(8 * LEAD as u64, 60)];
    let mut live = Played::<f64>::fed(disk.streamed(), 8);
    live.rig.honour_idle(true);
    // A zone over every key keeps four leads of the start in memory.
    live.play(256, 8 * LEAD, &events);
    let bytes = |live: &Played<f64>| live.controls.page_bytes();
    assert!(bytes(&live) > 0);
    // The note ends and the node goes to sleep before the work looks again.
    live.play_unfed(256, 2 * LEAD, &events);
    assert!(live.rig.is_skipped());
    assert!(bytes(&live) > 0);
    live.play(256, 2 * LEAD, &events);
    assert_eq!(bytes(&live), 0);
}

/// The work on a thread of its own while the node renders: whatever each finds of the other,
/// the output is a constant sample's and never steps by more than a slide does.
#[test]
fn a_work_on_its_own_thread_never_makes_the_node_click() {
    let disk = Disk::new(file(vec![every(CONSTANT, &[amount(MODES, 1)])], false));
    let events = [
        on(0, 60, 127),
        on(1_000, 64, 127),
        on(2_000, 67, 127),
        on(3_000, 72, 127),
        control(4_000, 64, 0),
    ];
    let mut live = Played::<f64>::fed(disk.streamed(), 8);
    let mut reference = Played::<f64>::new(disk.whole(), 8);
    let [want, _] = reference.play(128, 100_000, &events);
    let mut work = live.work.take().expect("a work");
    let done = AtomicBool::new(false);
    let [out, _] = std::thread::scope(|scope| {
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
    // The whole bank's largest step, a note's start, and a slide of the four at once.
    let loudest = want.iter().fold(0.0, |most: f64, &y| most.max(y));
    let step = largest_step(&out);
    assert!(step <= largest_step(&want) + loudest / 64.0, "{step}");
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
    let disk = Disk::new(file(vec![every(NOISE, &[])], false));
    let (notifiers, _tick) = Notifiers::new();
    let set = notifiers.handle();
    let rules = VoiceConfig::poly(8.try_into().expect("voices"));
    let (mut node, controls) = soundfont_instrument(config(rules), disk.streamed());
    let config = render(RenderMode::Realtime);
    let mut collector = Collector::new();
    let mut cx = PrepareContext::new(&config, &mut collector).with_notifiers(&set);
    let prepared = Node::<f64>::prepare(&mut node, &mut cx);
    let (declaration, processor) = prepared.expect("the node prepares");
    let (_, mut listener) = cx.into_notifier().expect("the node asks for its notifier");
    let rig = NodeRig::new(declaration, processor, config).expect("a rig");
    let mut live = Played::<f64>::on(rig, controls, RenderMode::Realtime);
    let mut work = Node::<f64>::take_work(&mut node).expect("a work");

    let (notifier, _other) = set.notifier();
    let mut cx = WorkContext::new(Frame::ZERO, &notifier);
    serve(work.as_mut());
    woken(&mut listener);
    live.block(256, &[]);
    assert!(!woken(&mut listener), "a silent block sends nothing");

    live.block(256, &[on(256, 60, 100)]);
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

/// An offline render of an bank whose file fails says so once, with the file's name, as a live
/// one does.
#[test]
fn an_offline_render_says_that_a_file_failed() {
    let disk = Disk::new(file(vec![every(NOISE, &[])], false));
    let rules = VoiceConfig::poly(8.try_into().expect("voices"));
    let (mut node, controls) = soundfont_instrument(config(rules), disk.streamed());
    // The file goes between the load and the render, as when a drive is pulled.
    disk.gone.store(true, Ordering::Relaxed);
    let mut offline = Played::<f64>::over(&mut node, controls, RenderMode::Offline);
    offline.play(256, 40_000, &[on(0, 60, 100)]);
    let [failure] = offline.failures.as_slice() else {
        panic!("one failure was expected: {:?}", offline.failures);
    };
    let name = failure.name().expect("the file's name");
    assert_eq!(name, Sample::default().name);
    assert!(
        failure.get_ref().is::<Fault<OpenSampleError>>(),
        "{failure}"
    );
}
