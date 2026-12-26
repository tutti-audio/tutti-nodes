//! What a synced node does about the rate of its transport: the renders the tests of each node
//! compare.

use arc_lend::Publisher;
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, Node, OutputFrame, RenderConfig};
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, LoopRegion, Machine, Playback, StopMode, Transport};
use tutti_ump::Ump;
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};

/// The frames of a block of the renders here, off the control grid.
pub const SYNCED_BLOCK: usize = 500;

/// A transport of `tempo` beats a minute that counts frames at `rate`, playing from beat 0 on
/// frame 0.
///
/// # Panics
///
/// When `tempo` is not a tempo.
#[must_use]
pub fn song_at(tempo: f64, rate: SampleRate) -> Transport {
    let tempo = TempoMap::constant(Bpm::new(tempo).expect("a tempo"));
    Transport::new(tempo, Default::default(), rate, Samples::new(4096))
        .with_playback(Playback::Playing {
            since: Frame::ZERO,
            from: Beat::ZERO,
        })
        .expect("a finite beat")
}

/// Panics unless `node` refuses to be prepared in a graph at 48 kHz, its transport counting frames
/// at 44.1 kHz, with a message that names both rates.
///
/// # Panics
///
/// When the node is prepared, or the refusal names another cause.
#[track_caller]
pub fn refuses_the_other_rate(mut node: impl Node<f64>) {
    let Err(error) = NodeRig::prepare(&mut node, RenderConfig::default()) else {
        panic!("a transport at 44.1 kHz was taken");
    };
    let error = error.to_string();
    assert!(
        error.contains("44100 Hz") && error.contains("48000 Hz"),
        "{error}"
    );
}

fn output(start: u64) -> OutputFrame {
    OutputFrame::new(
        Frame::new(start),
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    )
}

/// The first channel of the first audio output of `node` over `frames` frames from frame 0 of the
/// graph's outputs, in blocks of [`SYNCED_BLOCK`], `before` run before the block at each frame it
/// is given. Its first audio input is fed one fixed noise when `signal`, and every other input is
/// silent.
///
/// # Panics
///
/// When the node does not prepare or a block does not run.
pub fn rendered_publishing(
    node: impl Node<f64>,
    frames: u64,
    signal: bool,
    before: impl FnMut(u64),
) -> Vec<f64> {
    rendered(node, frames, SYNCED_BLOCK, signal, false, before)
}

fn rendered(
    mut node: impl Node<f64>,
    frames: u64,
    block: usize,
    signal: bool,
    skips: bool,
    mut before: impl FnMut(u64),
) -> Vec<f64> {
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).expect("the node prepares");
    rig.honour_idle(skips);
    let inputs: Vec<_> = rig
        .declaration()
        .audio_inputs()
        .iter()
        .map(|port| port.0)
        .collect();
    let out = rig
        .declaration()
        .audio_outputs()
        .iter()
        .next()
        .expect("an output")
        .0;
    let mut samples = Vec::new();
    let mut noise = 0x2545_f491_4f6c_dd1d_u64;
    for start in (0..frames).step_by(block) {
        before(start);
        for (index, &port) in inputs.iter().enumerate() {
            if signal && index == 0 {
                let mut planes = rig.audio_input_mut(port);
                for y in &mut planes.plane_mut(0)[..block] {
                    noise ^= noise << 13;
                    noise ^= noise >> 7;
                    noise ^= noise << 17;
                    *y = (noise >> 11) as f64 / (1_u64 << 52) as f64 - 1.0;
                }
            } else {
                rig.silence_audio_input(port);
            }
        }
        rig.run(Samples::new(block), output(start))
            .expect("the block runs");
        samples.extend_from_slice(&rig.audio_output(out).plane(0)[..block]);
    }
    samples
}

/// The events of the first event output of `node`, each at its frame, over `frames` frames as
/// [`rendered_publishing`] renders them, its first event input, if it has one, fed `events`, which
/// are in the order of their frames.
///
/// # Panics
///
/// When the node does not prepare or a block does not run.
pub fn heard_publishing(
    node: impl Node<f64>,
    frames: u64,
    events: &[(u64, Ump)],
    before: impl FnMut(u64),
) -> Vec<(u64, Ump)> {
    heard(node, frames, SYNCED_BLOCK, events, false, before)
}

fn heard(
    mut node: impl Node<f64>,
    frames: u64,
    block: usize,
    events: &[(u64, Ump)],
    skips: bool,
    mut before: impl FnMut(u64),
) -> Vec<(u64, Ump)> {
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).expect("the node prepares");
    rig.honour_idle(skips);
    let input = rig
        .declaration()
        .event_inputs()
        .iter()
        .next()
        .map(|port| port.0);
    let out = rig
        .declaration()
        .event_outputs()
        .iter()
        .next()
        .expect("an output")
        .0;
    let length = Samples::new(block);
    let mut heard = Vec::new();
    for start in (0..frames).step_by(block) {
        before(start);
        if let Some(input) = input {
            let slots = rig.event_input_mut(input);
            slots.clear();
            let mut list = slots.events_mut(length);
            for &(at, packet) in events {
                if (start..start + block as u64).contains(&at) {
                    let offset = Samples::new((at - start) as usize);
                    list.push(Timed::new(offset, packet))
                        .expect("room for the event");
                }
            }
        }
        rig.run(length, output(start)).expect("the block runs");
        let events = rig.event_output(out).events(length);
        heard.extend(
            events
                .iter()
                .map(|event| (start + event.offset.get() as u64, *event.value)),
        );
    }
    heard
}

/// The frames of [`changes`]' song.
const CHANGED: u64 = 48_000;

/// A block length that puts every one of [`changes`] inside a block, and those at 21 000 and 21 500
/// inside one.
const LONG_BLOCK: usize = 512;

/// A song that is started, slowed, moved, looped, stopped and started again, with the frame of each
/// change: two on one frame, each on a multiple of [`SYNCED_BLOCK`].
fn changes() -> Vec<(u64, Command)> {
    let at = |frame| At::Frame(Frame::new(frame));
    let slower = TempoMap::constant(Bpm::new(90.0).expect("a tempo"));
    let region = LoopRegion::new(Beat::new(5.0), Beat::new(5.5)).expect("a region");
    vec![
        (2_500, Command::Play { at: at(2_500) }),
        (
            9_500,
            Command::Tempo {
                map: slower,
                at: at(9_500),
            },
        ),
        (
            15_000,
            Command::Seek {
                to: Beat::new(5.25),
                at: at(15_000),
            },
        ),
        (
            15_000,
            Command::Loop {
                region: Some(region),
                at: at(15_000),
            },
        ),
        (
            21_000,
            Command::Stop {
                mode: StopMode::Pause,
                at: at(21_000),
            },
        ),
        (21_500, Command::Play { at: at(21_500) }),
        (
            32_000,
            Command::Stop {
                mode: StopMode::Pause,
                at: at(32_000),
            },
        ),
        (
            37_000,
            Command::Seek {
                to: Beat::new(2.0),
                at: at(37_000),
            },
        ),
        (39_500, Command::Play { at: at(39_500) }),
    ]
}

fn stopped_song() -> Machine {
    let tempo = TempoMap::constant(Bpm::new(120.0).expect("a tempo"));
    let rate = SampleRate::HZ_48000;
    Machine::new(Transport::new(
        tempo,
        Default::default(),
        rate,
        Samples::new(4096),
    ))
}

/// Publishes each change as it comes, on the first frame of a block.
fn publish_as_they_come(publisher: &Publisher<Transport>) -> impl FnMut(u64) {
    let mut machine = stopped_song();
    move |start| {
        let now = Frame::new(start);
        let due = changes().into_iter().filter(|(frame, _)| *frame == start);
        let mut changed = false;
        for (_, command) in due {
            changed |= machine
                .command(command, now)
                .expect("a command")
                .transport
                .is_some();
        }
        changed |= machine.advance(now).is_some();
        if changed {
            assert!(machine.transport().next_change().is_none());
            publisher.publish(machine.transport().clone());
        }
    }
}

/// Publishes every change before the first block.
fn publish_ahead(publisher: &Publisher<Transport>) {
    let mut machine = stopped_song();
    for (_, command) in changes() {
        machine.command(command, Frame::ZERO).expect("a command");
    }
    publisher.publish(machine.transport().clone());
}

/// Panics unless the node `make` makes for a transport renders a song whose changes were all
/// published before it, inside its blocks, as one whose changes come on the first frame of a block
/// each: bit for bit, with something heard, and whether or not the node is skipped where it may be.
/// Its first audio input is fed a noise when `signal`.
///
/// # Panics
///
/// As it says, and when the node does not run.
#[track_caller]
pub fn queued_changes_sound_on_their_frames<N: Node<f64>>(
    signal: bool,
    make: impl Fn(&Publisher<Transport>) -> N,
) {
    let publisher = Publisher::new(stopped_song().transport().clone());
    let come = publish_as_they_come(&publisher);
    let want = rendered(make(&publisher), CHANGED, SYNCED_BLOCK, signal, false, come);
    assert!(want.iter().any(|x| *x != want[0]), "the node does nothing");
    for skips in [false, true] {
        let publisher = Publisher::new(stopped_song().transport().clone());
        publish_ahead(&publisher);
        let got = rendered(make(&publisher), CHANGED, LONG_BLOCK, signal, skips, |_| {});
        let mut both = got.iter().zip(&want);
        let differs = both.position(|(a, b)| a.to_bits() != b.to_bits());
        assert_eq!(
            differs, None,
            "the first frame that differs, skipped: {skips}"
        );
    }
}

/// As [`queued_changes_sound_on_their_frames`], for a node with an event output, its event input
/// fed `events`.
///
/// # Panics
///
/// As it says, and when the node does not run.
#[track_caller]
pub fn queued_changes_are_sent_on_their_frames<N: Node<f64>>(
    events: &[(u64, Ump)],
    make: impl Fn(&Publisher<Transport>) -> N,
) {
    let publisher = Publisher::new(stopped_song().transport().clone());
    let come = publish_as_they_come(&publisher);
    let want = heard(make(&publisher), CHANGED, SYNCED_BLOCK, events, false, come);
    assert!(!want.is_empty(), "the node sends nothing");
    for skips in [false, true] {
        let publisher = Publisher::new(stopped_song().transport().clone());
        publish_ahead(&publisher);
        let got = heard(make(&publisher), CHANGED, LONG_BLOCK, events, skips, |_| {});
        assert_eq!(got, want, "skipped: {skips}");
    }
}
