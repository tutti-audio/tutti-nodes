//! A streamed instrument: the node with its feeder renders what the node renders of the same
//! instrument loaded whole. The samples are generated, and no test waits on a clock: it runs the
//! feeder and renders by turns.

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use assert_no_alloc::assert_no_alloc;
#[cfg(any(feature = "decode-flac", feature = "decode-vorbis"))]
use tutti_buffers::AudioBuf;
use tutti_buffers::{Float, MaxBlock};
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, AudioInput, AudioOutput, EventInput, OutputFrame, RenderConfig, RenderMode,
};
use tutti_nodes_sfz::{
    Fault, Lead, LoadSfz, LoadedSfz, OpenSampleError, Outputs, SfzConfig, SfzFeeder, SfzHandle,
    SfzNode, StreamSettings, VoiceFilled,
};
use tutti_sfz::SampleSource;
use tutti_sfz_file::{Limits, NoIncludes, Text};
use tutti_ump::Ump;
use tutti_units::{Frame, SampleRate, Samples, Seconds};

use crate::support::{LENGTH, level, off, on, wav};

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
            let list = list.lock().unwrap_or_else(PoisonError::into_inner);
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

/// A node with its feeder, if it has one to run, rendering in blocks.
struct Played<F: Float> {
    rig: NodeRig<F>,
    events: EventInput,
    /// The level control input, which nothing feeds: a node skips no block with sound there.
    level: AudioInput,
    outputs: Vec<AudioOutput>,
    handle: SfzHandle<F>,
    feeder: Option<SfzFeeder>,
    offline: bool,
    frame: usize,
}

impl<F: Float + tutti_dsp_sample::SamplePoint<F> + Into<f64>> Played<F> {
    fn over(node: &mut SfzNode<F>, handle: SfzHandle<F>, mode: RenderMode) -> Self {
        let rig = NodeRig::prepare(node, render(mode)).expect("the node prepares");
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
            handle,
            feeder: None,
            offline: mode == RenderMode::Offline,
            frame: 0,
        }
    }

    fn new(loaded: Arc<LoadedSfz<F>>, config: SfzConfig) -> Self {
        let (mut node, handle) = SfzNode::new(loaded, config);
        Self::over(&mut node, handle, RenderMode::Realtime)
    }

    /// With the node's feeder, which each block is then fed by.
    fn fed(loaded: Arc<LoadedSfz<F>>, config: SfzConfig) -> Self {
        let mut played = Self::new(loaded, config);
        played.feeder = played.handle.feeder();
        assert!(played.feeder.is_some());
        assert!(played.handle.feeder().is_none());
        played
    }

    /// Runs the feeder until it has nothing to read without the node.
    fn feed(&mut self) {
        let Some(feeder) = &mut self.feeder else {
            return;
        };
        for _ in 0..1_000 {
            if !matches!(feeder.fill(), Ok(VoiceFilled::Read { .. })) {
                return;
            }
        }
        panic!("the feeder did not stop reading");
    }

    /// The left channel of each output over the next `length` frames, one block, given those of
    /// `events`, whose frames count from the node's first, that fall in it. A live node renders
    /// under `assert_no_alloc`.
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
            assert_no_alloc(run);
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

    /// The first output over the next `frames` frames in blocks of `block`, the feeder run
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

    /// As [`play`](Self::play), with the feeder left alone.
    fn play_unfed(&mut self, block: usize, frames: usize, events: &[Timed<Ump>]) -> Vec<f64> {
        let feeder = self.feeder.take();
        let out = self.play(block, frames, events);
        self.feeder = feeder;
        out
    }

    fn missing(&self) -> u64 {
        self.handle.readings.missing.get().lost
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
    let mut live = Played::<f64>::fed(streamed(&first, &disk), SfzConfig::default());
    let mut reference = Played::<f64>::new(whole(&first), SfzConfig::default());
    live.play(256, 2 * LEAD, &events);
    reference.play(256, 2 * LEAD, &events);
    live.handle.set(streamed(&second, &disk));
    reference.handle.set(whole(&second));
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
    // The file is given back once its last voice has ended, and the feeder lets go of it too.
    let gone = live.handle.collect();
    assert_eq!(gone.len(), 1);
    live.feed();
    assert_eq!(Arc::strong_count(&gone[0]), 1);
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
    let (_, handle) = SfzNode::new(streamed::<f64>(&text, &disk), SfzConfig::default());
    let (mut node, fork) = handle.fork();
    let mut offline = Played::over(&mut node, fork, RenderMode::Offline);
    let (mut node, handle) = SfzNode::new(whole::<f64>(&text), SfzConfig::default());
    let mut reference = Played::over(&mut node, handle, RenderMode::Offline);
    let rendered = |offline: &mut Played<f64>, reference: &mut Played<f64>, what| {
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for _ in 0..4 {
            a.append(&mut offline.block(8_192, &events)[0]);
            b.append(&mut reference.block(8_192, &events)[0]);
        }
        same(&a, &b, what);
    };
    rendered(&mut offline, &mut reference, "offline");
    offline.handle.set(streamed(&other, &disk));
    reference.handle.set(whole(&other));
    rendered(&mut offline, &mut reference, "offline, set again");
    assert_eq!(offline.missing(), 0);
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
    let mut live = Played::<f64>::fed(streamed(text, &disk), config);
    let mut reference = Played::<f64>::new(whole(text), config);
    let lock = |list: &Mutex<Vec<&'static str>>, name| {
        list.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(name)
    };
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
    let feeder = live.feeder.as_ref().expect("a feeder");
    let mut faults: Vec<_> = feeder
        .faults()
        .map(|(path, fault)| {
            let changed = matches!(fault, Fault::Source(OpenSampleError::Changed));
            let source = matches!(fault, Fault::Source(OpenSampleError::Source(_)));
            (path.as_bytes().to_vec(), changed, source)
        })
        .collect();
    faults.sort();
    assert_eq!(
        faults,
        [
            (b"c5.wav".to_vec(), true, false),
            (b"ramp.wav".to_vec(), false, true)
        ]
    );
}

/// A node that has nothing to sound still takes the feeder's swaps, so the pages of an ended
/// note come back.
#[test]
fn an_idle_node_gives_its_pages_back() {
    let text = region("sample=noise.wav");
    let disk = Disk::default();
    let events = [on(0, 60), off(2 * LEAD as u64, 60)];
    let mut live = Played::<f64>::fed(streamed(&text, &disk), SfzConfig::default());
    live.rig.honour_idle(true);
    live.play(256, 2 * LEAD, &events);
    let bytes = |live: &Played<f64>| live.feeder.as_ref().map_or(0, SfzFeeder::page_bytes);
    assert!(bytes(&live) > 0);
    live.play(256, 4 * LEAD, &events);
    assert_eq!(bytes(&live), 0);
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
    let feeder = live.feeder.as_mut().expect("a feeder");
    assert!(matches!(feeder.fill(), Ok(VoiceFilled::Ready { .. })));
    assert_eq!(feeder.page_bytes(), 0);
}

/// The feeder on a thread of its own while the node renders: whatever each finds of the other,
/// the output is a constant sample's and never steps by more than a slide does, and what is late
/// is counted.
#[test]
fn a_feeder_on_its_own_thread_never_makes_the_node_click() {
    let text = region(
        "sample=c5.wav loop_mode=loop_continuous loop_start=1000 loop_end=90000 ampeg_attack=0.01",
    );
    let disk = Disk::default();
    let events = [on(0, 60), on(1_000, 64), on(2_000, 67), on(3_000, 72)];
    let mut live = Played::<f64>::fed(streamed(&text, &disk), SfzConfig::default());
    let mut feeder = live.feeder.take().expect("a feeder");
    let done = AtomicBool::new(false);
    let out = std::thread::scope(|scope| {
        scope.spawn(|| {
            // Bounded, so that a render that fails does not leave it running.
            for _ in 0..100_000_000_u64 {
                if done.load(Ordering::Acquire) {
                    break;
                }
                if !matches!(feeder.fill(), Ok(VoiceFilled::Read { .. })) {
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
