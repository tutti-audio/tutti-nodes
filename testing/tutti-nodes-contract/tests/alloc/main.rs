//! The allocation check runs a node inside `assert_no_alloc`, which aborts on an allocation: this
//! binary installs the allocator, so a node that passes here allocated nothing in `process`.

use assert_no_alloc::AllocDisabler;
use std::process::Command;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, EventInput, Io, Node, PrepareError, Processor,
    RenderConfig,
};
use tutti_nodes_contract::{Instance, Shape, process_does_not_allocate};
use tutti_ump::Ump;
use tutti_units::Samples;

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
        _config: &RenderConfig,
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
        _config: &RenderConfig,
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

fn notes(allocates: bool) -> Instance<f64> {
    let note_on = Ump::from_words(&[0x4090_3C00, 0xFFFF_0000]).expect("a note-on");
    Instance::new(Notes { allocates })
        .with_events(0, [tutti_events::Timed::new(Samples::new(5), note_on)])
}

#[test]
fn a_node_that_reads_its_events_without_allocating_passes() {
    process_does_not_allocate(|| notes(false), NOTES_SHAPE, RenderConfig::default());
}

/// The allocation gate aborts the process, so the check runs in a child: this test binary, called
/// again for this one test with the variable set.
#[test]
fn a_node_that_allocates_for_an_event_aborts_the_check() {
    const CHILD: &str = "TUTTI_NODES_CONTRACT_CHILD";
    if std::env::var_os(CHILD).is_some() {
        process_does_not_allocate(|| notes(true), NOTES_SHAPE, RenderConfig::default());
        return;
    }
    let child = Command::new(std::env::current_exe().expect("the path of this test binary"))
        .args([
            "a_node_that_allocates_for_an_event_aborts_the_check",
            "--exact",
            "--nocapture",
        ])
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
