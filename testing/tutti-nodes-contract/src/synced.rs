//! What a synced node does about the rate of its transport: the renders the tests of each node
//! compare.

use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, Node, OutputFrame, RenderConfig};
use tutti_tempo::TempoMap;
use tutti_timeline::{Playback, Transport};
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
    mut node: impl Node<f64>,
    frames: u64,
    signal: bool,
    mut before: impl FnMut(u64),
) -> Vec<f64> {
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).expect("the node prepares");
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
    for start in (0..frames).step_by(SYNCED_BLOCK) {
        before(start);
        for (index, &port) in inputs.iter().enumerate() {
            if signal && index == 0 {
                let mut planes = rig.audio_input_mut(port);
                for y in &mut planes.plane_mut(0)[..SYNCED_BLOCK] {
                    noise ^= noise << 13;
                    noise ^= noise >> 7;
                    noise ^= noise << 17;
                    *y = (noise >> 11) as f64 / (1_u64 << 52) as f64 - 1.0;
                }
            } else {
                rig.silence_audio_input(port);
            }
        }
        rig.run(Samples::new(SYNCED_BLOCK), output(start))
            .expect("the block runs");
        samples.extend_from_slice(&rig.audio_output(out).plane(0)[..SYNCED_BLOCK]);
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
    mut node: impl Node<f64>,
    frames: u64,
    events: &[(u64, Ump)],
    mut before: impl FnMut(u64),
) -> Vec<(u64, Ump)> {
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).expect("the node prepares");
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
    let block = Samples::new(SYNCED_BLOCK);
    let mut heard = Vec::new();
    for start in (0..frames).step_by(SYNCED_BLOCK) {
        before(start);
        if let Some(input) = input {
            let slots = rig.event_input_mut(input);
            slots.clear();
            let mut list = slots.events_mut(block);
            for &(at, packet) in events {
                if (start..start + SYNCED_BLOCK as u64).contains(&at) {
                    let offset = Samples::new((at - start) as usize);
                    list.push(Timed::new(offset, packet))
                        .expect("room for the event");
                }
            }
        }
        rig.run(block, output(start)).expect("the block runs");
        let events = rig.event_output(out).events(block);
        heard.extend(
            events
                .iter()
                .map(|event| (start + event.offset.get() as u64, *event.value)),
        );
    }
    heard
}
