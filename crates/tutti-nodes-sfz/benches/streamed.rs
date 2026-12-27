//! A block of 64 frames of 80 looped stereo voices: of an instrument loaded whole, of the same
//! streamed with every voice's pages in, and streamed with no work run, so that every voice is
//! past what is in memory and late.

use core::num::NonZeroUsize;
use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, Instant};

use criterion::{Criterion, criterion_group, criterion_main};
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::tutti_rt_notify::Notifiers;
use tutti_graph_node::{
    Alignment, Arrival, BackgroundWork, Due, EventInput, Node, OutputFrame, RenderConfig,
    WorkContext,
};
use tutti_nodes_contract::midi::{midi2_ump, note_number, timed};
use tutti_nodes_sfz::{LoadSfz, LoadedSfz, SfzConfig, SfzControls, SfzNode, StreamSettings};
use tutti_sfz::SampleSource;
use tutti_sfz_file::{Limits, NoIncludes, Text};
use tutti_ump::midi1::MidiChannel;
use tutti_ump::midi2::{Attribute, ChannelVoice, Velocity};
use tutti_ump::{Address, Group};
use tutti_units::{Frame, Samples};

const BLOCK: usize = 64;
const VOICES: usize = 80;
/// The frames of the sample.
const LENGTH: usize = 96_000;
/// A loop long enough that only its start and end are in memory.
const TEXT: &str = "<region> sample=noise.wav lokey=50 hikey=75 pitch_keycenter=60 \
                    loop_mode=loop_continuous loop_start=30000 loop_end=90000";

/// One stereo 16-bit file of noise at 48 kHz.
#[derive(Clone)]
struct Noise;

impl SampleSource for Noise {
    type Reader<'a> = Cursor<Vec<u8>>;
    type Error = std::io::Error;

    fn open(&self, _: &Text) -> Result<Self::Reader<'_>, Self::Error> {
        let data: Vec<u8> = (0..2 * LENGTH as u32)
            .flat_map(|i| {
                let mixed = i.wrapping_add(1).wrapping_mul(0x9E37_79B9);
                ((mixed >> 16) as u16).to_le_bytes()
            })
            .collect();
        let rate = 48_000_u32;
        let mut file = b"RIFF".to_vec();
        file.extend((36 + data.len() as u32).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(16_u32.to_le_bytes());
        file.extend([1, 0, 2, 0]);
        file.extend(rate.to_le_bytes());
        file.extend((rate * 4).to_le_bytes());
        file.extend([4, 0, 16, 0]);
        file.extend(b"data");
        file.extend((data.len() as u32).to_le_bytes());
        file.extend(data);
        Ok(Cursor::new(file))
    }
}

struct Played {
    rig: NodeRig<f32>,
    events: EventInput,
    frame: u64,
    controls: SfzControls<f32>,
    work: Option<Box<dyn BackgroundWork>>,
}

impl Played {
    fn new(loaded: Arc<LoadedSfz<f32>>) -> Self {
        let config = SfzConfig {
            voices: NonZeroUsize::new(VOICES).expect("some voices"),
            ..SfzConfig::default()
        };
        let (mut node, controls) = SfzNode::new(loaded, config);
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
            controls,
            work: node.take_work(),
        }
    }

    fn block(&mut self, strike: bool) {
        let slots = self.rig.event_input_mut(self.events);
        slots.clear();
        let mut slots = slots.events_mut(Samples::new(BLOCK));
        for voice in (0..VOICES).filter(|_| strike) {
            let address = Address {
                group: Group::MIN,
                channel: MidiChannel::new((voice / 16) as u8).expect("a channel"),
            };
            let message = ChannelVoice::NoteOn {
                note: note_number(53 + (voice % 16) as u8),
                velocity: Velocity::CENTER,
                attribute: Attribute::NoAttributeData,
            };
            let event: Timed<_> = timed(0, midi2_ump(address, message));
            slots.push(event).expect("room");
        }
        let output = OutputFrame::new(
            Frame::new(self.frame),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        self.rig.run(Samples::new(BLOCK), output).expect("a block");
        self.frame += BLOCK as u64;
    }

    fn sounding(&self) -> u32 {
        self.controls.readings.sounding.get()
    }

    fn missing(&self) -> u64 {
        self.controls.losses().missing.get() as u64
    }
}

fn loaded(streamed: bool) -> Arc<LoadedSfz<f32>> {
    let sfz = tutti_sfz_file::parse(TEXT.as_bytes(), &mut NoIncludes, &Limits::default())
        .expect("parses");
    let mut load = LoadSfz::new(sfz, Noise);
    if streamed {
        load = load.streamed(StreamSettings::default());
    }
    load.run().expect("an instrument")
}

fn run_dry(work: &mut dyn BackgroundWork) {
    let (notifiers, _tick) = Notifiers::new();
    let (notifier, _listener) = notifiers.notifier();
    let mut cx = WorkContext::new(Frame::ZERO, &notifier);
    while matches!(work.due(&mut cx), Due::Now { .. }) {
        work.step(&mut cx).expect("files that read");
    }
}

/// 80 voices sounding and past the frames in memory, with their pages where the node's work
/// reads for them.
fn playing(streamed: bool, fed: bool) -> (Played, Option<Box<dyn BackgroundWork>>) {
    let mut played = Played::new(loaded(streamed));
    let mut work = played.work.take().filter(|_| fed);
    played.block(true);
    // Past the head and into the loop.
    for _ in 0..1_000 {
        if let Some(work) = &mut work {
            run_dry(work.as_mut());
        }
        played.block(false);
    }
    assert_eq!(played.sounding(), VOICES as u32);
    (played, work)
}

fn blocks(c: &mut Criterion) {
    for (name, streamed, fed) in [
        ("whole", false, false),
        ("paged", true, true),
        ("late", true, false),
    ] {
        let (mut played, mut work) = playing(streamed, fed);
        let missing = played.missing();
        // The block is timed, and the work's steps between two blocks are not.
        c.bench_function(&format!("80 voices, {name}"), |b| {
            b.iter_custom(|blocks| {
                let mut taken = Duration::ZERO;
                for _ in 0..blocks {
                    if let Some(work) = &mut work {
                        run_dry(work.as_mut());
                    }
                    let from = Instant::now();
                    played.block(false);
                    taken += from.elapsed();
                }
                taken
            });
        });
        // Only the late voices miss frames.
        if let Some(work) = &mut work {
            run_dry(work.as_mut());
        }
        played.block(false);
        assert_eq!(played.missing() > missing, streamed && !fed, "{name}");
    }
}

criterion_group!(benches, blocks);
criterion_main!(benches);
