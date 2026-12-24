//! The allocation check runs a node inside `assert_no_alloc`, which aborts on an allocation: this
//! binary installs the allocator, so a node that passes here allocated nothing in `process`.

use assert_no_alloc::AllocDisabler;
use std::process::Command;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, EventInput, EventOutput, FixedRate, Io, Node,
    PrepareContext, PrepareError, Processor, RelativeRate, RenderConfig,
};
use tutti_nodes_contract::midi::{EVENTS_ONLY, timed};
use tutti_nodes_contract::{Instance, Shape, process_does_not_allocate};
use tutti_ump::Ump;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

const SHAPE: Shape = Shape {
    signals: 1,
    controls: 1,
};

/// `y = x` through the signal input, with a mono control input it ignores.
struct Copy;

struct CopyProcessor {
    signal: AudioInput,
    out: AudioOutput,
}

impl<F: Float> Node<F> for Copy {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(ChannelMap::MONO);
        let _control = ports.audio_input(ChannelMap::MONO);
        let out = ports.audio_output(ChannelMap::MONO);
        Ok((ports, Box::new(CopyProcessor { signal, out })))
    }
}

impl<F: Float> Processor<F> for CopyProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let mut block = io.audio_block(self.signal, self.out);
        let (input, mut output) = block.split();
        output.plane_mut(0).copy_from_slice(input.plane(0));
    }
}

#[test]
fn a_node_that_allocates_nothing_in_process_passes_at_f32_and_f64() {
    process_does_not_allocate(
        || Instance::<f32>::new(Copy),
        SHAPE,
        RenderConfig::default(),
    );
    process_does_not_allocate(
        || Instance::<f64>::new(Copy),
        SHAPE,
        RenderConfig::default(),
    );
}

/// `y = x` with an event input; `allocates` makes it box every event it reads.
struct Notes {
    allocates: bool,
}

struct NotesProcessor {
    allocates: bool,
    signal: AudioInput,
    notes: EventInput,
    out: AudioOutput,
}

impl<F: Float> Node<F> for Notes {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(ChannelMap::MONO);
        let notes = ports.event_input();
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = NotesProcessor {
            allocates: self.allocates,
            signal,
            notes,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl<F: Float> Processor<F> for NotesProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        for event in io.event_input(self.notes).iter() {
            if self.allocates {
                std::hint::black_box(Box::new(*event.value));
            }
        }
        let mut block = io.audio_block(self.signal, self.out);
        let (input, mut output) = block.split();
        output.plane_mut(0).copy_from_slice(input.plane(0));
    }
}

const NOTES_SHAPE: Shape = Shape {
    signals: 1,
    controls: 0,
};

fn note_on() -> Ump {
    Ump::from_words(&[0x4090_3C00, 0xFFFF_0000]).expect("a note-on")
}

fn notes(allocates: bool) -> Instance<f64> {
    Instance::new(Notes { allocates }).with_events(0, [timed(5, note_on())])
}

#[test]
fn a_node_that_reads_its_events_without_allocating_passes() {
    process_does_not_allocate(|| notes(false), NOTES_SHAPE, RenderConfig::default());
}

/// The allocation gate aborts the process, so a check that has to fail runs in a child: this test
/// binary, called again for the one test `name` with the variable set, which runs `check`.
fn aborts(name: &str, check: fn()) {
    const CHILD: &str = "TUTTI_NODES_CONTRACT_CHILD";
    if std::env::var_os(CHILD).is_some() {
        check();
        return;
    }
    let child = Command::new(std::env::current_exe().expect("the path of this test binary"))
        .args([name, "--exact", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .expect("the test binary starts");
    let said = String::from_utf8_lossy(&child.stderr);
    assert!(!child.status.success(), "the child passed the check");
    assert!(
        said.contains("memory allocation of"),
        "the child said: {said}"
    );
}

#[test]
fn a_node_that_allocates_for_an_event_aborts_the_check() {
    aborts(
        "a_node_that_allocates_for_an_event_aborts_the_check",
        || {
            process_does_not_allocate(|| notes(true), NOTES_SHAPE, RenderConfig::default());
        },
    );
}

/// Gives each event of its input again; `allocates` makes it box every event it gives.
struct Thru {
    allocates: bool,
}

struct ThruProcessor {
    allocates: bool,
    notes: EventInput,
    out: EventOutput,
}

impl<F: Float> Node<F> for Thru {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let notes = ports.event_input();
        let none = FixedRate::new(0).ok_or_else(|| PrepareError::failed("no rate"))?;
        let out = ports.event_output(RelativeRate::new(none).with_term(notes, 1));
        let processor = ThruProcessor {
            allocates: self.allocates,
            notes,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl<F: Float> Processor<F> for ThruProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let block = io.event_input(self.notes).iter();
        // The events are read into a fixed array, as the writer borrows the whole of `io`.
        let mut taken = [None; 4];
        for (slot, event) in taken.iter_mut().zip(block) {
            *slot = Some((event.offset, *event.value));
        }
        let mut out = io.event_output(self.out);
        for (offset, event) in taken.into_iter().flatten() {
            if self.allocates {
                std::hint::black_box(Box::new(event));
            }
            let _ = out.push_at(offset, event);
        }
    }
}

fn thru(allocates: bool) -> Instance<f64> {
    Instance::new(Thru { allocates }).with_events(0, [timed(5, note_on())])
}

#[test]
fn a_node_that_gives_events_without_allocating_passes() {
    process_does_not_allocate(|| thru(false), EVENTS_ONLY, RenderConfig::default());
}

#[test]
fn a_node_that_allocates_for_an_event_it_gives_aborts_the_check() {
    aborts(
        "a_node_that_allocates_for_an_event_it_gives_aborts_the_check",
        || process_does_not_allocate(|| thru(true), EVENTS_ONLY, RenderConfig::default()),
    );
}
