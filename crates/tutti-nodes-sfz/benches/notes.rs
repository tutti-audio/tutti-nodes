//! The cost of the messages that do the most work: one note on of a key with 100 regions, and
//! All Notes Off with 64 keys down, each a block of 64 frames with the message in it; and a
//! block of an MPE player's traffic, one Per-Note Pitch Bend a voice.

use core::num::NonZeroUsize;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, EventInput, OutputFrame, RenderConfig};
use tutti_mpe::zone::{Configuration, Kind, MemberCount};
use tutti_mpe::{Zone, Zones};
use tutti_nodes_contract::midi::{first_address, midi2_ump, note_number, timed};
use tutti_nodes_sfz::{LoadSfz, Outputs, SfzConfig, SfzNode};
use tutti_sfz::SampleSource;
use tutti_sfz_file::{Limits, NoIncludes, SourceNumber, Text};
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi1::U7;
use tutti_ump::midi1::channel_voice;
use tutti_ump::midi1::channel_voice::NoteNumber;
use tutti_ump::midi1::control_change::ControllerNumber;
use tutti_ump::midi2::{Attribute, BendValue, ChannelVoice, ControlValue, Velocity};
use tutti_ump::{Address, Ump};
use tutti_units::{Frame, Samples};

const BLOCK: usize = 64;

/// The instruments are of generators.
struct NoFiles;

#[derive(Debug, thiserror::Error)]
#[error("no such file")]
struct NoFile;

impl SampleSource for NoFiles {
    type Reader<'a> = std::io::Empty;
    type Error = NoFile;

    fn open(&self, _: &Text) -> Result<std::io::Empty, NoFile> {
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
        let config = SfzConfig {
            outputs: Outputs::new(outputs).expect("a count of outputs"),
            ..SfzConfig::default()
        };
        Self::with_config(text, voices, config)
    }

    fn with_config(text: &str, voices: usize, config: SfzConfig) -> Self {
        let sfz = tutti_sfz_file::parse(text.as_bytes(), &mut NoIncludes, &Limits::default())
            .expect("a text that parses");
        let loaded = LoadSfz::<f32, _>::new(sfz, NoFiles)
            .run()
            .expect("an instrument");
        let config = SfzConfig {
            voices: NonZeroUsize::new(voices).expect("some voices"),
            ..config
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
        let at_start = messages.iter().map(|&value| (0, value));
        self.block_at(at_start);
    }

    /// A block with each message at its frame, in order of the frames.
    fn block_at(&mut self, messages: impl IntoIterator<Item = (usize, Ump)>) {
        let slots = self.rig.event_input_mut(self.events);
        slots.clear();
        let mut slots = slots.events_mut(Samples::new(BLOCK));
        for (frame, value) in messages {
            let at = Timed {
                offset: Samples::new(frame),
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

/// The address and key of the voice `index`, 128 keys a channel.
fn voice_of(index: usize) -> (Address, NoteNumber) {
    let channel = u8::try_from(index / 128).expect("a channel");
    let address = Address {
        channel: MidiChannel::new(channel).expect("a channel"),
        ..first_address()
    };
    let key = u8::try_from(index % 128).expect("a key");
    (address, note_number(key))
}

/// `voices` messages spread over a block, one for each voice.
fn each_voice(voices: usize, message: impl Fn(NoteNumber) -> ChannelVoice) -> Vec<(usize, Ump)> {
    (0..voices)
        .map(|index| {
            let (address, key) = voice_of(index);
            (index * BLOCK / voices, midi2_ump(address, message(key)))
        })
        .collect()
}

/// A block of `voices` voices with nothing, with a Poly Pressure a voice, which cuts the block
/// where a bend does and moves no pitch, and with a Per-Note Pitch Bend a voice.
fn per_note_bends(c: &mut Criterion) {
    let text = "<region> sample=*sine lokey=0 hikey=127\n";
    let mut group = c.benchmark_group("block");
    for voices in [64, 256] {
        let sounding = || {
            let mut played = Played::new(text, voices);
            for index in 0..voices {
                let (address, key) = voice_of(index);
                let message = ChannelVoice::NoteOn {
                    note: key,
                    velocity: Velocity::CENTER,
                    attribute: Attribute::NoAttributeData,
                };
                played.block(&[midi2_ump(address, message)]);
            }
            played
        };
        let pressure = each_voice(voices, |note| ChannelVoice::PolyPressure {
            note,
            value: ControlValue::CENTER,
        });
        // Two bends in turn, so that each block moves every note.
        let bends = [0x8100_0000, 0x7F00_0000].map(|value| {
            each_voice(voices, |note| ChannelVoice::PerNotePitchBend {
                note,
                value: BendValue::new(value),
            })
        });
        let mut quiet = sounding();
        group.bench_function(format!("{voices} voices, quiet"), |b| {
            b.iter(|| quiet.block(&[]));
        });
        let mut pressed = sounding();
        group.bench_function(format!("{voices} voices, a pressure each"), |b| {
            b.iter(|| pressed.block_at(pressure.iter().copied()));
        });
        let mut bent = sounding();
        let mut turn = 0;
        group.bench_function(format!("{voices} voices, a bend each"), |b| {
            b.iter(|| {
                bent.block_at(bends[turn].iter().copied());
                turn ^= 1;
            });
        });
    }
    group.finish();
}

/// A block of `voices` voices on the 15 Member Channels of a zone, with nothing, and with a
/// Pitch Bend on each Member Channel and on the Manager Channel; and the same notes with no
/// zone and nothing, so that the zone is all that differs from the zone's quiet block.
fn zone_bends(c: &mut Criterion) {
    let text = "<region> sample=*sine lokey=0 hikey=127\n";
    let members = MemberCount::new(15).expect("a count");
    let zone = Zone::from(Configuration::new(Kind::Lower, members));
    let mut group = c.benchmark_group("block");
    let on_channel = |index: usize, message| {
        let address = Address {
            channel: MidiChannel::new(u8::try_from(index).expect("a channel")).expect("a channel"),
            ..first_address()
        };
        midi2_ump(address, message)
    };
    for voices in [64, 256] {
        let sounding = |zones| {
            let config = SfzConfig {
                zones,
                ..SfzConfig::default()
            };
            let mut played = Played::with_config(text, voices, config);
            for index in 0..voices {
                let message = ChannelVoice::NoteOn {
                    note: note_number(u8::try_from(index / 15 + 40).expect("a key")),
                    velocity: Velocity::CENTER,
                    attribute: Attribute::NoAttributeData,
                };
                played.block(&[on_channel(1 + index % 15, message)]);
            }
            played
        };
        let bends = [0x8100_0000, 0x7F00_0000].map(|value| {
            let message = ChannelVoice::PitchBend(BendValue::new(value));
            (0..16)
                .map(|channel| (channel * BLOCK / 16, on_channel(channel, message)))
                .collect::<Vec<_>>()
        });
        let zoned = Some(Zones::from_zone(zone));
        let mut outside = sounding(None);
        group.bench_function(format!("{voices} voices on those channels, quiet"), |b| {
            b.iter(|| outside.block(&[]));
        });
        let mut quiet = sounding(zoned);
        group.bench_function(format!("{voices} voices in a zone, quiet"), |b| {
            b.iter(|| quiet.block(&[]));
        });
        let mut bent = sounding(zoned);
        let mut turn = 0;
        group.bench_function(format!("{voices} voices in a zone, 16 bends"), |b| {
            b.iter(|| {
                bent.block_at(bends[turn].iter().copied());
                turn ^= 1;
            });
        });
    }
    group.finish();
}

/// Blocks of 512 frames of 64 voices that all read controller 200, with no control input and
/// with one whose signal moves on every frame.
fn control_input(c: &mut Criterion) {
    const FRAMES: usize = 512;
    let text = "<region> sample=*sine volume_oncc200=6";
    let mut group = c.benchmark_group("64 voices, block of 512");
    for (name, numbers) in [("no control input", &[][..]), ("a moving one", &[200])] {
        let config = SfzConfig {
            control_inputs: numbers.iter().copied().map(SourceNumber::new).collect(),
            ..SfzConfig::default()
        };
        let mut played = Played::with_config(text, 64, config);
        let inputs = played.rig.declaration().audio_inputs().iter();
        if let Some((signal, _)) = inputs.skip(1).last() {
            let mut planes = played.rig.audio_input_mut(signal);
            for (frame, sample) in planes.plane_mut(0).iter_mut().enumerate() {
                *sample = (frame % FRAMES) as f32 / FRAMES as f32;
            }
        }
        let notes: Vec<Ump> = (0..64).map(|key| on(32 + key)).collect();
        played.block(&notes);
        group.bench_function(name, |b| {
            b.iter(|| {
                played.rig.event_input_mut(played.events).clear();
                let output = OutputFrame::new(
                    Frame::new(played.frame),
                    Alignment::new(Samples::ZERO),
                    Arrival::new(Samples::ZERO),
                );
                let frames = Samples::new(FRAMES);
                played.rig.run(frames, output).expect("a block");
                played.frame += FRAMES as u64;
            });
        });
    }
    group.finish();
}

criterion_group!(
    benches,
    note_on_of_100_regions,
    all_notes_off_with_64_keys,
    outputs,
    per_note_bends,
    zone_bends,
    control_input
);
criterion_main!(benches);
