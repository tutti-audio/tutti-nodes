//! [`VoiceFeed`]: what a patch's processor side gives the voices as a block renders.

use core::num::NonZeroUsize;
use core::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tutti_buffers::Float;
use tutti_graph_contract::Instance;
use tutti_graph_node::{
    BackgroundWork, Due, Node, PrepareContext, PrepareError, WorkContext, WorkError,
};
use tutti_nodes_instrument::{
    Instrument, InstrumentControls, InstrumentPatch, InstrumentVoice, PatchReader, VoiceChannel,
    VoiceFeed, VoiceOutputs,
};
use tutti_ump::midi2::{ControlValue, Velocity};
use tutti_units::{Amplitude, Frame, SampleRate, Samples, Semitones};
use tutti_voice_allocation::{Glide, NoteStart, NoteVoice, Patch, VoicePitch};

use crate::support::{Level, One, on, rules, streams};

/// A [`Level`] voice that writes only while it has been given something to read: without it,
/// silence, counted as missing.
#[derive(Clone, Default)]
struct Fed {
    level: Level,
    number: Option<usize>,
    lent: bool,
    missing: usize,
    seen: Arc<Seen>,
}

/// What the voices and their feed saw.
#[derive(Default)]
struct Seen {
    /// The first frame the reader was given last.
    first: AtomicUsize,
    /// A bit for each voice number one call of `before_render` was given.
    numbers: AtomicUsize,
    /// The calls of `before_render` that were not given every voice.
    short: AtomicUsize,
    calls: AtomicUsize,
    /// The longest span a voice rendered.
    longest: AtomicUsize,
}

impl NoteVoice for Fed {
    type Context = ();

    fn start(&mut self, note: &NoteStart, context: &()) {
        self.level.start(note, context);
    }

    fn retarget(
        &mut self,
        pitch: VoicePitch,
        velocity: Velocity,
        pressure: ControlValue,
        g: Option<Glide>,
    ) {
        self.level.retarget(pitch, velocity, pressure, g);
    }

    fn tune(&mut self, tune: Semitones) {
        self.level.tune(tune);
    }

    fn release(&mut self, velocity: Velocity) {
        self.level.release(velocity);
    }

    fn damp(&mut self) {
        self.level.damp();
    }

    fn level(&self) -> Amplitude {
        self.level.level()
    }
}

impl InstrumentVoice for Fed {
    fn prepare(&mut self, rate: SampleRate) {
        self.level.prepare(rate);
    }

    fn number(&mut self, number: usize) {
        self.number = Some(number);
    }

    fn missing(&self) -> Samples {
        Samples::new(self.missing)
    }

    fn render<F: Float>(
        &mut self,
        channel: &VoiceChannel<'_>,
        context: &(),
        out: VoiceOutputs<'_, F>,
    ) {
        self.seen.longest.fetch_max(out.len(), Ordering::Relaxed);
        if self.lent {
            self.level.render(channel, context, out);
        } else {
            self.missing += out.len();
        }
    }

    fn is_at_rest(&self) -> bool {
        self.level.is_at_rest()
    }
}

/// The feed of `voices` voices: it lends to every voice but the one numbered `without`.
#[derive(Clone)]
struct Feed {
    voices: usize,
    max_frames: Option<NonZeroUsize>,
    without: Option<usize>,
    seen: Arc<Seen>,
}

impl VoiceFeed<Fed> for Feed {
    fn max_frames(&self) -> Option<NonZeroUsize> {
        self.max_frames
    }

    fn before_render(&mut self, voices: &mut dyn Iterator<Item = &mut Fed>) {
        let numbers = voices.fold(0, |bits, voice| {
            bits | voice.number.map_or(0, |number| 1 << number)
        });
        self.seen.numbers.fetch_or(numbers, Ordering::Relaxed);
        if numbers != (1 << self.voices) - 1 {
            self.seen.short.fetch_add(1, Ordering::Relaxed);
        }
        self.seen.calls.fetch_add(1, Ordering::Relaxed);
    }

    fn render_voice(&mut self, voice: &mut Fed, render: &mut dyn FnMut(&mut Fed)) {
        voice.lent = voice.number != self.without;
        render(voice);
        voice.lent = false;
    }
}

impl InstrumentPatch<Fed> for Feed {
    type Reader = Self;

    fn reader(&self, _: &mut PrepareContext<'_>, _: NonZeroUsize) -> Result<Self, PrepareError> {
        Ok(self.clone())
    }
}

impl PatchReader<Fed> for Feed {
    fn read<R>(
        &mut self,
        first: Frame,
        block: impl FnOnce(&dyn Patch, &(), &mut dyn VoiceFeed<Fed>) -> R,
    ) -> R {
        // A test's frames are far within `usize`.
        self.seen
            .first
            .store(first.get() as usize, Ordering::Relaxed);
        block(&One, &(), self)
    }
}

/// An instrument of `feed.voices` voices fed by `feed`.
fn fed(feed: &Feed) -> (Instrument<Fed, Feed>, InstrumentControls) {
    let voice = Fed {
        seen: Arc::clone(&feed.seen),
        ..Fed::default()
    };
    Instrument::new(rules(feed.voices), feed.clone(), voice)
}

fn feed(voices: usize, max_frames: usize) -> Feed {
    Feed {
        voices,
        max_frames: NonZeroUsize::new(max_frames),
        without: None,
        seen: Arc::default(),
    }
}

/// Every span, and every note a new one takes the voice of, renders through the feed, which is
/// given every voice before each, however the block is cut: the output is that of voices fed
/// nothing.
#[test]
fn a_feed_has_every_voice_and_changes_no_sample() {
    // The third note takes the first one's voice, whose fade renders through the feed too.
    let events = [on(0, 60), on(10, 62), on(100, 64)];
    let plain = Instrument::new(rules(2), One, Level::default()).0;
    let want = streams::<f64>(Instance::new(plain).with_events(0, events), 6);
    for piece in [0, 7, 64] {
        let feed = feed(2, piece);
        let (node, controls) = fed(&feed);
        let got = streams::<f64>(Instance::new(node).with_events(0, events), 6);
        assert_eq!(got, want, "pieces of {piece}");
        assert_eq!(feed.seen.numbers.load(Ordering::Relaxed), 0b11);
        assert_eq!(feed.seen.short.load(Ordering::Relaxed), 0);
        assert_eq!(controls.losses().missing, Samples::ZERO);
    }
}

/// Where the feed asks for pieces, no span of a voice is longer, and `before_render` comes once for
/// each.
#[test]
fn a_block_renders_in_the_pieces_the_feed_asks_for() {
    let feed = feed(2, 7);
    let (node, _) = fed(&feed);
    streams::<f64>(Instance::new(node).with_events(0, [on(0, 60)]), 3);
    assert_eq!(feed.seen.longest.load(Ordering::Relaxed), 7);
    // Three blocks of 64 frames, ten pieces each.
    assert_eq!(feed.seen.calls.load(Ordering::Relaxed), 30);
}

/// The reader is given the first frame of each block, from which it says what it plays.
#[test]
fn the_reader_is_given_the_blocks_first_frame() {
    let feed = feed(1, 0);
    streams::<f64>(Instance::new(fed(&feed).0), 3);
    // Three blocks of 64 frames.
    assert_eq!(feed.seen.first.load(Ordering::Relaxed), 128);
}

/// A [`Feed`] with work of its own.
struct Working(Feed);

/// Work with nothing to do, ever.
struct Over;

impl BackgroundWork for Over {
    fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
        Due::Done
    }

    fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
        Ok(())
    }
}

impl InstrumentPatch<Fed> for Working {
    type Reader = Feed;

    fn reader(&self, _: &mut PrepareContext<'_>, _: NonZeroUsize) -> Result<Feed, PrepareError> {
        Ok(self.0.clone())
    }

    fn take_work(&mut self) -> Option<Box<dyn BackgroundWork>> {
        Some(Box::new(Over))
    }
}

#[test]
fn the_node_hands_on_the_patchs_work() {
    let (mut node, _) = Instrument::new(rules(1), Working(feed(1, 0)), Fed::default());
    assert!(Node::<f32>::take_work(&mut node).is_some());
    let mut without = fed(&feed(1, 0)).0;
    assert!(Node::<f32>::take_work(&mut without).is_none());
}

/// The frames a voice gives without what it reads are counted on the node.
#[test]
fn the_frames_voices_miss_are_counted() {
    let mut feed = feed(2, 0);
    feed.without = Some(1);
    let (node, controls) = fed(&feed);
    let [left, _] = streams::<f64>(
        Instance::new(node).with_events(0, [on(0, 60), on(0, 62)]),
        3,
    );
    assert!(left.iter().all(|&x| x > 0.0), "the fed voice sounds");
    assert_eq!(controls.losses().missing, Samples::new(3 * 64));
}
