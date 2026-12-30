//! The work that runs a voice feeder for a node, over a source of its own: when it is due, what it
//! runs first, and how a file that fails is reported. The frame `i` of every file is `i as i16`.
//! The feeder itself is tested in `tutti-stream`.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::{Arc, MutexGuard};
use std::time::Duration;

use bytemuck::{Pod, Zeroable};
use tutti_buffers::{ChannelCount, SampleFormat};
use tutti_graph_node::tutti_rt_notify::{Notifier, Notifiers};
use tutti_graph_node::{BackgroundWork, Due, WorkContext, WorkError};
use tutti_nodes_stream::tutti_graph_node;
use tutti_nodes_stream::{VoiceReadingHandle, VoiceReadingWork, take_unreported_error};
use tutti_rt_lock::Mutex;
use tutti_stream::Window;
use tutti_stream::tutti_audio_paging::{AnyPage, PagedSample, SampleId, WindowFilling};
use tutti_stream::{Fault, VoiceFeeder, VoiceFillProgress, VoicePages, VoiceSource};
use tutti_units::{Amplitude, Frame, Samples, Seconds};

/// The length of every file.
const LENGTH: usize = 1 << 20;
/// The frames of every file that are in memory: the first ones.
const RESIDENT: usize = 50_000;
/// The frames a voice reads in one lead.
const LEAD: usize = 40_000;
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct Voice {
    /// One more than the sample read, so that zero is no voice.
    sample: u32,
    /// The frame it is at.
    at: u32,
    level: f32,
}

fn voice(sample: u32, at: usize) -> Voice {
    Voice {
        sample: sample + 1,
        at: at as u32,
        level: 1.0,
    }
}

/// What a test tells the source and hears from it.
#[derive(Default)]
struct Files {
    opens: Vec<u32>,
    reads: Vec<(u32, usize)>,
    /// The samples that do not open.
    broken: Vec<u32>,
    /// The samples whose open panics.
    panicking: Vec<u32>,
    /// The frames the file of a sample really has.
    ends: BTreeMap<u32, usize>,
    gone: Vec<u32>,
    changed: bool,
}

#[derive(Debug, thiserror::Error)]
#[error("sample {0} is broken")]
struct Broken(u32);

struct Source {
    files: Arc<Mutex<Files>>,
    open_files: NonZeroUsize,
    resident: Vec<Range<Samples>>,
}

struct File {
    sample: u32,
    ends: usize,
    files: Arc<Mutex<Files>>,
}

fn lock(files: &Mutex<Files>) -> MutexGuard<'_, Files> {
    files.lock()
}

fn id(sample: u32) -> SampleId {
    SampleId {
        instrument: 1,
        sample,
    }
}

impl VoiceSource for Source {
    type Voice = Voice;
    type File = File;
    type Name = u32;
    type Error = Broken;

    fn refresh(&mut self) -> bool {
        std::mem::take(&mut lock(&self.files).changed)
    }

    fn lead(&self) -> Seconds {
        Seconds::new(1.0)
    }

    fn open_files(&self) -> NonZeroUsize {
        self.open_files
    }

    fn sample(&self, voice: &Voice) -> Option<SampleId> {
        voice.sample.checked_sub(1).map(id)
    }

    fn level(&self, voice: &Voice) -> Amplitude {
        Amplitude::new(f64::from(voice.level)).unwrap_or(Amplitude::UNITY)
    }

    fn upcoming(&self, voice: &Voice, leads: f64, spans: &mut Vec<Range<Samples>>) {
        let from = voice.at as usize;
        let to = from + (leads * LEAD as f64) as usize;
        spans.push(Samples::new(from)..Samples::new(to));
    }

    fn paged(&self, sample: SampleId) -> Option<PagedSample<'_>> {
        if lock(&self.files).gone.contains(&sample.sample) {
            return None;
        }
        let shape = AnyPage::shape(SampleFormat::I16, Samples::new(LENGTH), ChannelCount::MONO)
            .expect("a shape");
        Some(PagedSample {
            sample,
            shape,
            resident: &self.resident,
        })
    }

    fn name(&self, sample: SampleId) -> Option<u32> {
        (!lock(&self.files).gone.contains(&sample.sample)).then_some(sample.sample)
    }

    fn name_to_text(name: &u32) -> Cow<'_, str> {
        format!("file {name}").into()
    }

    fn open(&self, sample: SampleId) -> Result<(File, SampleFormat), Broken> {
        let sample = sample.sample;
        let mut files = lock(&self.files);
        files.opens.push(sample);
        if files.broken.contains(&sample) {
            return Err(Broken(sample));
        }
        let panics = files.panicking.contains(&sample);
        let ends = files.ends.get(&sample).copied().unwrap_or(LENGTH);
        drop(files);
        assert!(!panics, "sample {sample} panics");
        let file = File {
            sample,
            ends,
            files: Arc::clone(&self.files),
        };
        Ok((file, SampleFormat::I16))
    }

    fn read(
        file: &mut File,
        from: Samples,
        page: &mut WindowFilling<'_>,
    ) -> Result<Samples, Broken> {
        let from = from.get();
        lock(&file.files).reads.push((file.sample, from));
        let plane = page.plane_mut::<i16>(0).ok_or(Broken(file.sample))?;
        let count = plane.len().min(file.ends.saturating_sub(from));
        for (i, sample) in plane.iter_mut().take(count).enumerate() {
            *sample = (from + i) as i16;
        }
        Ok(Samples::new(count))
    }
}

struct Rig {
    feeder: VoiceFeeder<Source>,
    pages: VoicePages<Voice>,
    files: Arc<Mutex<Files>>,
}

impl Rig {
    fn new(voices: usize) -> Self {
        Self::with(voices, 128)
    }

    fn with(voices: usize, open_files: usize) -> Self {
        let files = Arc::new(Mutex::new(Files::default()));
        let source = Source {
            files: Arc::clone(&files),
            open_files: NonZeroUsize::new(open_files).expect("some"),
            resident: vec![Samples::ZERO..Samples::new(RESIDENT)],
        };
        let (feeder, pages) = VoiceFeeder::new(source, voices);
        Self {
            feeder,
            pages,
            files,
        }
    }

    /// Fills and installs until the feeder has nothing more to read.
    fn run_dry(&mut self) {
        for _ in 0..256 {
            let filled = self.feeder.fill().expect("pages that live");
            self.pages.install();
            if matches!(filled, VoiceFillProgress::Complete { .. }) {
                return;
            }
        }
        panic!("the feeder did not run out of pages to read");
    }
}

/// Work that drops the pages at its first step, as a processor dropped while a step runs does, and
/// counts its steps.
struct Before {
    pages: Option<VoicePages<Voice>>,
    steps: Arc<Mutex<u32>>,
}

impl BackgroundWork for Before {
    fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
        Due::After {
            wait: Duration::from_secs(1),
            time_left: None,
        }
    }

    fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
        *self.steps.lock() += 1;
        self.pages = None;
        Ok(())
    }
}

/// A work over the rig's feeder, with what it runs first and its handle.
struct Run {
    work: VoiceReadingWork<Source, Before>,
    handle: VoiceReadingHandle,
    /// The pages, unless the work before the feeder has them.
    pages: Option<VoicePages<Voice>>,
    steps: Arc<Mutex<u32>>,
    files: Arc<Mutex<Files>>,
    notifier: Notifier,
}

impl Run {
    fn new(rig: Rig, drops_the_pages: bool) -> Self {
        let Rig {
            feeder,
            pages,
            files,
        } = rig;
        let (notifiers, _tick) = Notifiers::new();
        let (notifier, _listener) = notifiers.notifier();
        let steps = Arc::default();
        let (first_pages, pages) = if drops_the_pages {
            (Some(pages), None)
        } else {
            (None, Some(pages))
        };
        let first = Before {
            pages: first_pages,
            steps: Arc::clone(&steps),
        };
        let handle = VoiceReadingHandle::default();
        let work = VoiceReadingWork::new(first, feeder, &handle, notifier.clone());
        Self {
            work,
            handle,
            pages,
            steps,
            files,
            notifier,
        }
    }

    fn pages(&mut self) -> &mut VoicePages<Voice> {
        self.pages.as_mut().expect("the pages")
    }

    fn due(&mut self) -> Due {
        let mut cx = WorkContext::new(Frame::ZERO, &self.notifier);
        self.work.due(&mut cx)
    }

    fn step(&mut self) -> Result<(), WorkError> {
        let mut cx = WorkContext::new(Frame::ZERO, &self.notifier);
        self.work.step(&mut cx)
    }

    /// Steps while the work is due at once, with no install, and returns the names of what failed.
    fn serve(&mut self) -> Vec<String> {
        let mut failed = Vec::new();
        for _ in 0..1_000 {
            if !matches!(self.due(), Due::Now { .. }) {
                return failed;
            }
            if let Err(error) = self.step() {
                let fault = error.get_ref().downcast_ref::<Fault<Broken>>();
                assert!(matches!(fault, Some(Fault::Source(_))), "{error:?}");
                failed.push(error.name().expect("a name").to_owned());
            }
        }
        panic!("the work did not come to rest");
    }
}

/// A file that fails is reported once with its name, and once more where it fails again after a
/// retry.
#[test]
fn a_failed_file_is_reported_once_by_its_name() {
    let mut run = Run::new(Rig::new(2), false);
    lock(&run.files).broken.extend([0, 1]);
    for v in 0..2 {
        run.pages().state(v, Some(voice(v as u32, 45_000)));
    }
    let mut failed = run.serve();
    failed.sort_unstable();
    assert_eq!(failed, ["file 0", "file 1"]);
    assert!(run.serve().is_empty());
    run.handle.retry();
    let mut failed = run.serve();
    failed.sort_unstable();
    assert_eq!(failed, ["file 0", "file 1"]);
}

/// A node that fills for itself, as an offline render does, takes each failure once, as the error
/// it reports, with the name of its file.
#[test]
fn a_fault_is_taken_once_with_the_name_of_its_file() {
    let mut rig = Rig::new(2);
    lock(&rig.files).broken.extend([0, 1]);
    for v in 0..2 {
        rig.pages.state(v, Some(voice(v as u32, 45_000)));
    }
    rig.run_dry();
    // Bounded, so that a fault given again and again fails the test rather than hanging it.
    let errors = std::iter::from_fn(|| take_unreported_error(&mut rig.feeder)).take(8);
    let mut names: Vec<_> = errors
        .map(|error| error.name().expect("a name").to_owned())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["file 0", "file 1"]);
    assert!(take_unreported_error(&mut rig.feeder).is_none());
    assert_eq!(rig.feeder.faults().count(), 2);
}

/// The pages say once that they have sent something, and the work is then due at once until its
/// next step, so that whoever runs it can be woken.
#[test]
fn what_the_pages_send_makes_the_work_due() {
    let mut run = Run::new(Rig::new(1), false);
    assert!(!run.pages().take_wake_request());
    assert!(matches!(
        run.due(),
        Due::After {
            time_left: None,
            ..
        }
    ));
    run.pages().state(0, Some(voice(0, 45_000)));
    assert!(run.pages().take_wake_request());
    assert!(!run.pages().take_wake_request(), "once");
    // It has read nothing yet, so it cannot say how long the pages last.
    assert_eq!(
        run.due(),
        Due::Now {
            time_left: Seconds::ZERO
        }
    );
    run.serve();
    assert!(matches!(
        run.due(),
        Due::After {
            time_left: None,
            ..
        }
    ));
}

/// With every page of a voice sent and not yet answered, the work waits to be woken and says how
/// long the pages last; the answers make it due.
#[test]
fn a_work_with_no_slot_to_fill_waits_for_the_answers() {
    let mut run = Run::new(Rig::new(1), false);
    run.pages().state(0, Some(voice(0, 45_000)));
    run.serve();
    // The voice takes one sample after another: each takes slots whose swaps nothing answers,
    // until the next has none.
    for sample in 1..=Window::SLOTS as u32 {
        run.pages().state(0, Some(voice(sample, 45_000)));
        run.serve();
    }
    let due = run.due();
    assert!(
        matches!(
            due,
            Due::After {
                time_left: Some(_),
                ..
            }
        ),
        "{due:?}"
    );
    run.pages().install();
    assert!(matches!(run.due(), Due::Now { .. }), "{:?}", run.due());
}

/// Once the pages are gone the feeder's buffers are, and the work is done.
#[test]
fn a_work_without_pages_is_done_and_takes_no_bytes() {
    let mut run = Run::new(Rig::new(1), false);
    run.pages().state(0, Some(voice(0, 45_000)));
    run.serve();
    assert!(run.handle.page_bytes() > 0);
    run.pages = None;
    run.step().expect("nothing fails");
    assert_eq!(run.handle.page_bytes(), 0);
    assert_eq!(run.due(), Due::Done);
}

/// Pages dropped between the work before and the feeder, in one step: that work is stepped once
/// more, so that it sees the processor gone.
#[test]
fn a_processor_gone_during_a_step_has_the_work_before_stepped_again() {
    let mut run = Run::new(Rig::new(1), true);
    run.step().expect("nothing fails");
    assert_eq!(*run.steps.lock(), 2);
    assert_eq!(run.due(), Due::Done);
}
