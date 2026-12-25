//! The changes of a transport in a graph whose nodes render different distances ahead.

use arc_lend::Publisher;
use tutti_buffers::{ChannelMap, MaxBlock};
use tutti_graph::{Graph, NodeKey, Port, Wire};
use tutti_graph_node::Node;
use tutti_nodes_dynamics::{Detection, Limiter, Lookahead};
use tutti_nodes_modulation::{Automation, Breakpoint, BreakpointCurve, Law};
use tutti_nodes_modulator::{LfoWave, Tremolo};
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, LoopRegion, Machine, StopMode, Transport};
use tutti_units::{Beat, BeatDuration, Bipolar, Bpm, Db, Frame, Losses, SampleRate, Samples};

const BLOCK: usize = 64;
const FRAMES: usize = 24_000;
/// The frames the limiter looks ahead.
const LATENCY: usize = 240;

/// A start, a tempo, a seek with a loop, a stop and a start again, none on the edge of a block.
fn changes() -> Vec<(u64, Command)> {
    let at = |frame| At::Frame(Frame::new(frame));
    let map = TempoMap::constant(Bpm::new(90.0).unwrap());
    let region = LoopRegion::new(Beat::new(2.0), Beat::new(2.125)).unwrap();
    let to = Beat::new(2.0625);
    let mode = StopMode::Pause;
    vec![
        (1_001, Command::Play { at: at(1_001) }),
        (5_003, Command::Tempo { map, at: at(5_003) }),
        (9_007, Command::Seek { to, at: at(9_007) }),
        (
            9_007,
            Command::Loop {
                region: Some(region),
                at: at(9_007),
            },
        ),
        (
            17_011,
            Command::Stop {
                mode,
                at: at(17_011),
            },
        ),
        (20_011, Command::Play { at: at(20_011) }),
    ]
}

/// The beat of the song at `frame`, from the changes by hand: 24 000 frames a beat, then 32 000.
fn beat(frame: usize) -> f64 {
    let lap = |from: f64, frames: usize| (from + frames as f64 / 32_000.0) % 0.125;
    match frame {
        ..1_001 => 0.0,
        1_001..5_003 => (frame - 1_001) as f64 / 24_000.0,
        5_003..9_007 => 4_002.0 / 24_000.0 + (frame - 5_003) as f64 / 32_000.0,
        9_007..17_011 => 2.0 + lap(0.0625, frame - 9_007),
        17_011..20_011 => 2.0 + lap(0.0625, 17_011 - 9_007),
        _ => 2.0 + lap(0.0625, 17_011 - 9_007 + frame - 20_011),
    }
}

/// When the app gives its commands.
#[derive(Clone, Copy, PartialEq)]
enum Given {
    /// All before the first block.
    Before,
    /// Each in the last block that leaves it in time: from the frames rendered and the latency.
    InTime,
    /// Each in the block before its frame, as if no node rendered ahead.
    Late,
}

/// The place of the song as an automation gives it, through a limiter that has it rendered ahead,
/// and the same through a tremolo after the limiter, which is not; and the changes lost.
fn rendered(given: Given) -> ([Vec<f64>; 2], Losses) {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let rate = SampleRate::HZ_48000;
    let mut machine = Machine::new(Transport::new(
        tempo,
        Default::default(),
        rate,
        Samples::new(BLOCK),
    ));
    let transport = Publisher::new(machine.transport().clone());
    let mut waiting = changes();
    let give = |machine: &mut Machine, from: usize, due: &[(u64, Command)]| {
        for (_, command) in due {
            machine
                .command(command.clone(), Frame::new(from as u64))
                .unwrap();
        }
        transport.publish(machine.transport().clone());
    };
    if given == Given::Before {
        give(&mut machine, 0, &std::mem::take(&mut waiting));
    }

    // A level under the limiter's threshold, which passes as it is.
    let point = |at, value| Breakpoint {
        at: Beat::new(at),
        value,
        to_next: Law::Linear,
    };
    let line = BreakpointCurve::try_from(vec![point(0.0, 0.0), point(4.0, 0.25)]).unwrap();
    let (automation, place) = Automation::<f64>::new(&transport, line);
    let (limiter, cells) =
        Limiter::<f64>::new(ChannelMap::MONO, Lookahead::DEFAULT, Detection::SamplePeak);
    // A threshold on the ceiling drives by nothing.
    cells.threshold.store(Db::new(0.0));
    cells.ceiling.store(Db::new(0.0));
    let (tremolo, swing) = Tremolo::<f64>::synced(
        ChannelMap::MONO,
        LfoWave::Sine,
        &transport,
        BeatDuration::new(0.125),
        Bipolar::MAX,
    );

    let parts = Graph::<f64>::builder()
        .max_block(MaxBlock::new(Samples::new(BLOCK)).unwrap())
        .workers(0)
        .build()
        .unwrap();
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);
    let mut add = |key, node: Box<dyn Node<f64>>| {
        let key = NodeKey::new(key);
        let declaration = graph.add(key, node).map_err(|e| e.to_string()).unwrap();
        let input = declaration
            .audio_inputs()
            .iter()
            .next()
            .map(|(port, _)| port);
        let output = declaration.audio_outputs().iter().next().unwrap().0;
        (
            input.map(|input| Port::new(key, input)),
            Port::new(key, output),
        )
    };
    let (_, automation) = add(1, Box::new(automation));
    let (into_limiter, limiter) = add(2, Box::new(limiter));
    let (into_tremolo, tremolo) = add(3, Box::new(tremolo));
    let outputs = [4, 5].map(|key| {
        graph
            .add_output(NodeKey::new(key), ChannelMap::MONO)
            .unwrap()
    });
    for (from, to) in [
        (automation, into_limiter.unwrap()),
        (limiter, into_tremolo.unwrap()),
        (limiter, outputs[0]),
        (tremolo, outputs[1]),
    ] {
        graph.connect(Wire::audio(from, to)).unwrap();
    }
    graph.commit().unwrap();
    assert_eq!(graph.output_latency().get(), Samples::new(LATENCY));

    let mut out = [Vec::new(), Vec::new()];
    for start in (0..FRAMES).step_by(BLOCK) {
        let from = match given {
            Given::Late => start,
            _ => start + LATENCY,
        };
        let due = waiting.partition_point(|(frame, _)| (*frame as usize) < from + BLOCK);
        if due > 0 {
            let due: Vec<_> = waiting.drain(..due).collect();
            give(&mut machine, from, &due);
        }
        let mut k = 0;
        renderer.render(Samples::new(BLOCK), |_, _, planes| {
            out[k].extend_from_slice(planes.plane(0));
            k += 1;
        });
        // The past is forgotten, which changes nothing.
        if machine.advance(Frame::new(start as u64)).is_some() {
            transport.publish(machine.transport().clone());
        }
    }
    let losses = [place.transport_losses.get(), swing.transport_losses.get()];
    (
        out,
        Losses::lost(losses.iter().map(|losses| losses.lost).sum()),
    )
}

#[test]
fn queued_changes_are_on_their_frames_in_a_graph_with_latency() {
    let (before, lost) = rendered(Given::Before);
    assert_eq!(lost, Losses::ZERO);
    for (frame, &got) in before[0].iter().enumerate().skip(LATENCY) {
        let want = beat(frame) / 16.0;
        assert!(
            (got - want).abs() < 1e-9,
            "frame {frame}: {got}, not {want}"
        );
    }
    let (in_time, lost) = rendered(Given::InTime);
    assert_eq!(lost, Losses::ZERO);
    assert!(
        in_time == before,
        "given in time, the song is the one known from the start"
    );
    // Without the latency in the count, the automation has rendered past every change.
    let (late, lost) = rendered(Given::Late);
    assert!(late != before);
    assert!(lost.lost >= 5, "{lost:?}");
}
