//! The cost of the messages that do the most work: one note on of a key with 100 regions, and
//! All Notes Off with 64 keys down. Each is a block of 64 frames with the message in it.

use core::num::NonZeroUsize;
use std::borrow::Cow;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, EventInput, OutputFrame, RenderConfig};
use tutti_nodes_contract::midi::{first_address, midi2_ump, note_number, timed};
use tutti_nodes_sfz::{LoadSfz, Outputs, SfzConfig, SfzNode};
use tutti_sfz::SampleSource;
use tutti_sfz_file::{Limits, NoIncludes, Text};
use tutti_ump::Ump;
use tutti_ump::midi1::U7;
use tutti_ump::midi1::channel_voice;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi2::{Attribute, ChannelVoice, Velocity};
use tutti_units::{Frame, Samples};

const BLOCK: usize = 64;

/// The instruments are of generators.
struct NoFiles;

#[derive(Debug, thiserror::Error)]
#[error("no such file")]
struct NoFile;

impl SampleSource for NoFiles {
    type Error = NoFile;

    fn sample(&mut self, _: &Text) -> Result<Cow<'_, [u8]>, NoFile> {
        Err(NoFile)
    }
}

/// A node, its event input and the frame it is at.
struct Played {
    rig: NodeRig<f32>,
    events: EventInput,
    frame: u64,
}

impl Played {
    fn new(text: &str, voices: usize) -> Self {
        Self::with_outputs(text, voices, 1)
    }

    fn with_outputs(text: &str, voices: usize, outputs: usize) -> Self {
        let sfz = tutti_sfz_file::parse(text.as_bytes(), &mut NoIncludes, &Limits::default())
            .expect("a text that parses");
        let loaded = LoadSfz::<f32, _>::new(sfz, NoFiles)
            .run()
            .expect("an instrument");
        let config = SfzConfig {
            voices: NonZeroUsize::new(voices).expect("some voices"),
            outputs: Outputs::new(outputs).expect("a count of outputs"),
            ..SfzConfig::default()
        };
        let (mut node, _) = SfzNode::new(loaded, config);
        let rig = NodeRig::prepare(&mut node, RenderConfig::default()).expect("prepares");
        let [events] = rig
            .declaration()
            .event_inputs()
            .indices()
            .expect("one input");
        Self {
            rig,
            events,
            frame: 0,
        }
    }

    fn block(&mut self, messages: &[Ump]) {
        let slots = self.rig.event_input_mut(self.events);
        slots.clear();
        let mut slots = slots.events_mut(Samples::new(BLOCK));
        for &value in messages {
            let at = Timed {
                offset: Samples::ZERO,
                value,
            };
            slots.push(at).expect("room");
        }
        let output = OutputFrame::new(
            Frame::new(self.frame),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        self.rig.run(Samples::new(BLOCK), output).expect("a block");
        self.frame += BLOCK as u64;
    }
}

fn on(key: u8) -> Ump {
    let message = ChannelVoice::NoteOn {
        note: note_number(key),
        velocity: Velocity::CENTER,
        attribute: Attribute::NoAttributeData,
    };
    midi2_ump(first_address(), message)
}

fn all_notes_off() -> Ump {
    let message = channel_voice::Message::ControlChange {
        controller: ControllerNumber::new(123).expect("a controller"),
        value: U7::MIN,
    };
    timed(
        0,
        tutti_nodes_contract::midi::midi1_ump(first_address(), message),
    )
    .value
}

fn note_on_of_100_regions(c: &mut Criterion) {
    let text = "<region> sample=*sine key=60\n".repeat(100);
    let mut group = c.benchmark_group("block");
    // The block alone, to take from the others.
    group.bench_function("100 regions, silent", |b| {
        b.iter_batched(
            || Played::new(&text, 100),
            |mut played| {
                played.block(&[]);
                played
            },
            BatchSize::LargeInput,
        );
    });
    // The same 100 voices a block after they started: what of the note on's block is rendering.
    group.bench_function("100 regions, sounding", |b| {
        b.iter_batched(
            || {
                let mut played = Played::new(&text, 100);
                played.block(&[on(60)]);
                played
            },
            |mut played| {
                played.block(&[]);
                played
            },
            BatchSize::LargeInput,
        );
    });
    group.bench_function("100 regions, note on", |b| {
        b.iter_batched(
            || Played::new(&text, 100),
            |mut played| {
                played.block(&[on(60)]);
                played
            },
            BatchSize::LargeInput,
        );
    });
    group.finish();
}

fn all_notes_off_with_64_keys(c: &mut Criterion) {
    let text = "<region> sample=*sine ampeg_release=1\n";
    let down = || {
        let mut played = Played::new(text, 64);
        for key in 32..96 {
            played.block(&[on(key)]);
        }
        played
    };
    let mut group = c.benchmark_group("block");
    group.bench_function("64 voices, no message", |b| {
        b.iter_batched(
            down,
            |mut played| {
                played.block(&[]);
                played
            },
            BatchSize::LargeInput,
        );
    });
    group.bench_function("64 voices, all notes off", |b| {
        b.iter_batched(
            down,
            |mut played| {
                played.block(&[all_notes_off()]);
                played
            },
            BatchSize::LargeInput,
        );
    });
    group.finish();
}

/// What the outputs and sends cost a block with nothing or one voice to write to them.
fn outputs(c: &mut Criterion) {
    let text = "<region> sample=*sine\n";
    let mut group = c.benchmark_group("block");
    for outputs in [1, 16] {
        let mut silent = Played::with_outputs(text, 8, outputs);
        group.bench_function(format!("{outputs} outputs, silent"), |b| {
            b.iter(|| silent.block(&[]));
        });
        let mut one = Played::with_outputs(text, 8, outputs);
        one.block(&[on(60)]);
        group.bench_function(format!("{outputs} outputs, one voice"), |b| {
            b.iter(|| one.block(&[]));
        });
    }
    group.finish();
}

criterion_group!(
    benches,
    note_on_of_100_regions,
    all_notes_off_with_64_keys,
    outputs
);
criterion_main!(benches);
