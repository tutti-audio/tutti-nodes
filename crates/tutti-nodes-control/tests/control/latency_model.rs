//! Random runs of a publisher with a graph in small: blocks rendered at random moments, also
//! while a change is committed, nodes that compute as far ahead as their latency, commands,
//! latencies that grow and shrink, and graphs that remove a node with a last call, which the
//! renderer spends a block of the old graph on.
//!
//! A second kind of run gives commands of every kind between such commits, and looks at the order
//! they take effect in.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use tutti_music::MeterMap;
use tutti_nodes_control::{TransportPublisher, TransportSource};
use tutti_tempo::TempoMap;
use tutti_timeline::{
    At, Command, CommandId, CommandResult, LoopRegion, PlayState, StopMode, Transport,
};
use tutti_units::{Beat, BeatDuration, Bpm, Frame, SampleRate, Samples};

const BLOCK: u64 = 16;
const LATENCIES: [u64; 5] = [0, 24, 80, 200, 640];
const RUNS: u64 = 6_000;
const STEPS: u64 = 40;

/// A generator of numbers that are the same on every run (xorshift).
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }
}

/// A node that computes `halves` halves of the graph's latency ahead.
#[derive(Clone, Copy)]
struct Node {
    halves: u64,
    lead: u64,
    /// Whether the last frame it computed played, and the beat there.
    last: Option<(bool, Beat)>,
}

struct Graph {
    /// The frames rendered.
    rendered: u64,
    nodes: [Node; 3],
    /// The latency of the plan the renderer has.
    latency: u64,
    /// The latency of a plan committed and not yet taken, and whether it removes a node with a
    /// last call.
    sent: Option<(u64, bool)>,
    /// The latency of a plan taken whose first block was the old plan's last.
    adopted: Option<u64>,
    /// Whether a block has begun, and so has taken its plan, but its frames are not counted yet.
    inside_a_block: bool,
    /// What was computed for each frame.
    computed: BTreeMap<u64, (bool, Beat)>,
    /// The frames some node ever computed as playing.
    played: BTreeSet<u64>,
    log: Vec<String>,
}

impl Graph {
    fn new() -> Self {
        let node = |halves| Node {
            halves,
            lead: 0,
            last: None,
        };
        Self {
            rendered: 0,
            nodes: [node(0), node(1), node(2)],
            latency: 0,
            sent: None,
            adopted: None,
            inside_a_block: false,
            computed: BTreeMap::new(),
            played: BTreeSet::new(),
            log: Vec::new(),
        }
    }

    /// As the renderer, which takes the plan committed last as it begins a block. A plan that
    /// removes a node with a last call is taken in a block that the old one renders, and renders
    /// the next block before another is taken.
    fn take(&mut self) {
        let latency = if let Some(latency) = self.adopted.take() {
            latency
        } else {
            match self.sent.take() {
                Some((latency, false)) => latency,
                Some((latency, true)) => {
                    self.adopted = Some(latency);
                    return;
                }
                None => return,
            }
        };
        if latency > self.latency {
            self.forgive_computed_starts();
        }
        // With less latency, what was computed further ahead is not what will be heard.
        if latency < self.latency {
            self.computed.split_off(&(self.rendered + latency));
        }
        self.latency = latency;
        for node in &mut self.nodes {
            let lead = latency * node.halves / 2;
            // One that goes back in the song computes frames again.
            if lead < node.lead {
                node.last = None;
            }
            node.lead = lead;
        }
    }

    /// Before a longer latency is taken: a node passes over frames that another has computed
    /// already, and a start among them is not one the publisher can move.
    fn forgive_computed_starts(&mut self) {
        for node in &mut self.nodes {
            let next = self.rendered + node.lead;
            if self.played.range(next..).next().is_some() {
                node.last = None;
            }
        }
    }

    /// Takes the plan of a block, once, however long the block is under way.
    fn begin_block(&mut self) {
        if !self.inside_a_block {
            self.take();
            self.inside_a_block = true;
        }
    }

    fn render(&mut self, source: &TransportSource, seed: u64) {
        self.begin_block();
        self.inside_a_block = false;
        let read = source.current();
        for node in &mut self.nodes {
            for frame in self.rendered + node.lead..self.rendered + node.lead + BLOCK {
                let position = read.at(Frame::new(frame)).position_at(Frame::new(frame));
                let now = (matches!(position.state, PlayState::Playing), position.beat);
                let known = *self.computed.entry(frame).or_insert(now);
                assert_eq!(
                    known, now,
                    "seed {seed}: frame {frame} changed, lead {}, at {}: {:#?}",
                    node.lead, self.rendered, self.log
                );
                // Stopped and then anything: the song is where it stopped, so a start that the
                // node passed over shows.
                if let Some((false, beat)) = node.last {
                    assert_eq!(
                        beat, now.1,
                        "seed {seed}: lead {} missed a start before {frame}, at {}: {:#?}",
                        node.lead, self.rendered, self.log
                    );
                }
                if now.0 {
                    self.played.insert(frame);
                }
                node.last = Some(now);
            }
        }
        self.rendered += BLOCK;
    }
}

fn stopped() -> Transport {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let rate = SampleRate::new(1_000.0).unwrap();
    Transport::new(
        tempo,
        MeterMap::default(),
        rate,
        Samples::new(BLOCK as usize),
    )
}

fn run(seed: u64) {
    let mut random = Random((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let mut transport = TransportPublisher::new(stopped());
    let source = transport.source();
    let graph = RefCell::new(Graph::new());
    // The last commit that was made: its latency, and the frames rendered as it began.
    let mut last_commit: Option<(u64, u64)> = None;
    // The latency that the publisher takes the renderer to compute ahead by: that of the last
    // commit that blocks have been rendered during or since.
    let mut taken_to_run = None;
    // Half the runs render no more than a block between their steps, so that commits follow each
    // other faster than a graph is sure to compute.
    let blocks_at_once = if seed.is_multiple_of(2) { 12 } else { 2 };
    for _ in 0..STEPS {
        let rendered = graph.borrow().rendered;
        let now = Frame::new(rendered);
        match random.below(8) {
            0..=2 => {
                for _ in 0..random.below(blocks_at_once) {
                    graph.borrow_mut().render(&source, seed);
                }
            }
            3 => transport.advance(now),
            4 | 5 => {
                let at = match random.below(3) {
                    0 => At::NextBlock,
                    1 => At::Frame(Frame::new(rendered + random.below(900))),
                    _ => At::NextBar,
                };
                let command = if random.below(3) == 0 {
                    let mode = StopMode::Pause;
                    Command::Stop { at, mode }
                } else {
                    Command::Play { at }
                };
                graph
                    .borrow_mut()
                    .log
                    .push(format!("{rendered}: {command:?}"));
                // A full queue is refused.
                let _ = transport.command(command, now);
            }
            _ => {
                let latency = LATENCIES[random.below(LATENCIES.len() as u64) as usize];
                if let Some((latency, at)) = last_commit
                    && rendered > at
                {
                    taken_to_run = Some(latency);
                }
                // What `change_latency` says it cannot tell: that the renderer has yet to take
                // the graph it is taken to run, and still computes further ahead. A commit that
                // then raises the latency of the last graph is left out.
                let running = graph.borrow().latency;
                let raises = last_commit.is_some_and(|(last, _)| latency > last);
                if raises && taken_to_run.is_some_and(|taken| running > taken) {
                    continue;
                }
                let (before, after) = (random.below(4), random.below(4));
                let fails = random.below(8) == 0;
                let removes_a_last_call = random.below(3) == 0;
                // The renderer takes the plan of a block, and the commit is sent while it is
                // inside it.
                let is_inside_a_block = random.below(2) == 0;
                graph.borrow_mut().log.push(format!(
                    "{rendered}: latency {latency}, {before}+{after} blocks, fails {fails}, \
                     last call {removes_a_last_call}"
                ));
                let commit = || {
                    for _ in 0..before {
                        graph.borrow_mut().render(&source, seed);
                    }
                    if fails {
                        return Err(());
                    }
                    // Not inside the very first block, where the frames rendered read 0 as
                    // before it: `change_latency` says that it adds no block there.
                    if is_inside_a_block && graph.borrow().rendered > 0 {
                        graph.borrow_mut().begin_block();
                    }
                    // Before the first block the renderer has no graph to remove a node from.
                    let has_a_graph = graph.borrow().rendered > 0;
                    let removes_a_last_call = removes_a_last_call && has_a_graph;
                    graph.borrow_mut().sent = Some((latency, removes_a_last_call));
                    for _ in 0..after {
                        graph.borrow_mut().render(&source, seed);
                    }
                    Ok(())
                };
                let reachable = || Frame::new(graph.borrow().rendered);
                let committed =
                    transport.change_latency(Samples::new(latency as usize), reachable, commit);
                assert_eq!(committed.is_err(), fails);
                if !fails {
                    last_commit = Some((latency, rendered));
                }
            }
        }
    }
    for _ in 0..80 {
        graph.borrow_mut().render(&source, seed);
    }
}

/// No node sees the song start other than at its first frame, and no frame a node computed
/// changes, but for the one case that `change_latency` leaves.
#[test]
fn no_node_misses_a_start_or_sees_a_computed_frame_change() {
    for seed in 0..RUNS {
        run(seed);
    }
}

/// Returns a command for the next block, of any kind.
fn any_command(random: &mut Random) -> Command {
    let at = At::NextBlock;
    let beat = Beat::new(random.below(32) as f64);
    match random.below(6) {
        0 => Command::Play { at },
        1 => Command::Stop {
            at,
            mode: StopMode::Pause,
        },
        2 => Command::Seek { to: beat, at },
        3 => Command::Loop {
            region: LoopRegion::new(Beat::ZERO, beat + BeatDuration::new(4.0)),
            at,
        },
        4 => Command::Tempo {
            map: TempoMap::constant(Bpm::new(60.0 + random.below(120) as f64).unwrap()),
            at,
        },
        _ => Command::Meter {
            map: MeterMap::default(),
            at,
        },
    }
}

/// Keeps the frame each command that ended in the last `advance` took effect on.
fn note_applied(transport: &TransportPublisher, applied: &mut BTreeMap<CommandId, Frame>) {
    for finished in transport.finished() {
        if let CommandResult::Applied { frame } = finished.result {
            applied.insert(finished.id, frame);
        }
    }
}

fn run_commands_in_order(seed: u64) {
    let mut random = Random((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let mut transport = TransportPublisher::new(stopped());
    let mut rendered = 0;
    let mut applied = BTreeMap::new();
    let mut last_tempo = None;
    let mut waiting = Vec::new();
    // What `earliest_command_frame` returned last, and for each command that a commit of a longer
    // latency has not moved since it was given.
    let mut earliest = Frame::ZERO;
    let mut unmoved = BTreeMap::new();
    let mut last_latency = 0;
    for _ in 0..STEPS {
        let next = transport.earliest_command_frame(Frame::new(rendered));
        assert!(next >= earliest, "seed {seed}: {next:?} after {earliest:?}");
        earliest = next;
        match random.below(8) {
            0 => rendered += BLOCK * random.below(60),
            1 => {
                transport.advance(Frame::new(rendered));
                note_applied(&transport, &mut applied);
            }
            2 if !waiting.is_empty() => {
                let cancelled = waiting[random.below(waiting.len() as u64) as usize];
                let _ = transport.cancel_if(Frame::new(rendered), |id, _| id == cancelled);
            }
            2..=5 => {
                let command = any_command(&mut random);
                // A full queue is refused.
                if let Ok(id) = transport.command(command.clone(), Frame::new(rendered)) {
                    waiting.push(id);
                    unmoved.insert(id, next);
                    if let Command::Tempo { map, .. } = command {
                        last_tempo = Some((id, map));
                    }
                }
            }
            _ => {
                let latency = LATENCIES[random.below(LATENCIES.len() as u64) as usize];
                let during = BLOCK * random.below(4);
                let fails = random.below(8) == 0;
                let frames = std::cell::Cell::new(rendered);
                let commit = || {
                    frames.set(frames.get() + during);
                    if fails { Err(()) } else { Ok(()) }
                };
                let reachable = || Frame::new(frames.get());
                let committed =
                    transport.change_latency(Samples::new(latency as usize), reachable, commit);
                assert_eq!(committed.is_err(), fails);
                rendered = frames.get();
                if latency > last_latency {
                    unmoved.clear();
                }
                if !fails {
                    last_latency = latency;
                }
            }
        }
    }
    transport.advance(Frame::new(1_000_000));
    note_applied(&transport, &mut applied);
    for (id, frame) in &unmoved {
        if let Some(applied) = applied.get(id) {
            assert_eq!(applied, frame, "seed {seed}: command {id:?}");
        }
    }
    // In the order of their numbers, which is the order given.
    let frames: Vec<Frame> = applied.values().copied().collect();
    assert!(
        frames.is_sorted(),
        "seed {seed}: a command took effect before one given earlier: {applied:?}"
    );
    if let Some((id, map)) = last_tempo
        && applied.contains_key(&id)
    {
        assert_eq!(*transport.transport().tempo_map(), map, "seed {seed}");
    }
}

/// Commands for the next block take effect in the order given, so that a newer one of any kind
/// wins over an older one, whatever is committed between them.
#[test]
fn commands_take_effect_in_the_order_given() {
    for seed in 0..RUNS {
        run_commands_in_order(seed);
    }
}

/// With a commit every block, latencies up and down, the latency that counts is never longer than
/// the longest of the graphs committed lately, so a lower one counts in the end.
#[test]
fn a_lower_latency_counts_while_commits_go_on() {
    // Two windows of the three blocks a graph may take to compute, and a block for each to be
    // seen in.
    const LATELY: u64 = 8 * BLOCK;
    for seed in 0..RUNS {
        let mut random = Random((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut transport = TransportPublisher::new(stopped());
        let mut committed: Vec<(u64, usize)> = Vec::new();
        for step in 1..STEPS {
            let now = step * BLOCK;
            let latency = LATENCIES[random.below(LATENCIES.len() as u64) as usize] as usize;
            transport
                .change_latency(
                    Samples::new(latency),
                    || Frame::new(now),
                    || Ok::<(), ()>(()),
                )
                .unwrap();
            committed.push((now, latency));
            // Those of late, and the one that ran before them.
            let old = committed
                .iter()
                .filter(|(at, _)| *at + LATELY < now)
                .count();
            let longest = committed[old.saturating_sub(1)..]
                .iter()
                .map(|(_, latency)| *latency)
                .max()
                .unwrap();
            assert!(
                transport.latency().get() <= longest,
                "seed {seed}: at {now}, {:?} counts: {committed:?}",
                transport.latency()
            );
        }
    }
}
