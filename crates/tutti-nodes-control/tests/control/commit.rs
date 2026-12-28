//! A publisher with a real graph: where a command that waits lands when a commit changes the
//! latency, also while the renderer spends a block on the last calls of a removed node.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tutti_graph::{
    AudioInput, AudioOutput, ChannelMap, Declaration, EventOutput, Graph, Io, Latency, Node,
    NodeKey, PrepareContext, PrepareError, Processor, Renderer,
};
use tutti_music::MeterMap;
use tutti_nodes_control::{SyncedTransport, TransportPublisher};
use tutti_rt_metrics::shared_counter;
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, PlayState, Transport};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};

const BLOCK: usize = 512;

/// The first frame a follower computed at which the song played, and the beat there, as bits.
struct FirstPlayingFrame {
    frame: AtomicU64,
    beat: AtomicU64,
}

/// Reads the transport at the start of each block it computes.
struct Follower(Option<SyncedTransport>, Arc<FirstPlayingFrame>);
struct FollowerProcessor(SyncedTransport, Arc<FirstPlayingFrame>, AudioOutput);

impl Node<f32> for Follower {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let output = declaration.audio_output(ChannelMap::MONO);
        let transport = self.0.take().expect("prepared once");
        let processor = FollowerProcessor(transport, Arc::clone(&self.1), output);
        Ok((declaration, Box::new(processor)))
    }
}

impl Processor<f32> for FollowerProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let first = io.output_frame();
        let block = first..first + io.block_frames();
        self.0.read(block, |transport| {
            let position = transport
                .expect("the graph's rate")
                .at(first)
                .position_at(first);
            let is_first = self.1.frame.load(Ordering::Relaxed) == u64::MAX;
            if is_first && matches!(position.state, PlayState::Playing) {
                let beat = position.beat.get().to_bits();
                self.1.beat.store(beat, Ordering::Relaxed);
                self.1.frame.store(first.get(), Ordering::Relaxed);
            }
        });
        io.audio_output(self.2).plane_mut(0).fill(0.0);
    }
}

/// Passes nothing on, and says it delays by so many frames.
struct NodeWithLatency(usize);
struct NodeWithLatencyProcessor(AudioOutput);

impl Node<f32> for NodeWithLatency {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let _input: AudioInput = declaration.audio_input(ChannelMap::MONO);
        let output = declaration.audio_output(ChannelMap::MONO);
        declaration.set_latency(Latency::new(Samples::new(self.0)).expect("a small latency"));
        Ok((declaration, Box::new(NodeWithLatencyProcessor(output))))
    }
}

impl Processor<f32> for NodeWithLatencyProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.audio_output(self.0).plane_mut(0).fill(0.0);
    }
}

/// A node with a last call, so the renderer spends a block on it once it is removed.
struct NodeWithLastCall;
struct NodeWithLastCallProcessor;

impl Node<f32> for NodeWithLastCall {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let _events: EventOutput =
            declaration.event_output(tutti_graph::FixedRate::new(1).unwrap());
        declaration.set_final_call(tutti_graph::FixedRate::new(1).unwrap());
        Ok((declaration, Box::new(NodeWithLastCallProcessor)))
    }
}

impl Processor<f32> for NodeWithLastCallProcessor {
    fn process(&mut self, _: &mut Io<'_, '_, f32>) {}
}

fn render(renderer: &mut Renderer<f32>) {
    renderer.render(Samples::new(BLOCK), |_, _, _| {});
}

/// A Play waits, and a commit brings a node that computes 600 frames ahead. The node computes the
/// first frame of the song. With `after_a_last_call`, the commit before removed a node whose last
/// call the renderer has just spent a block on, so it takes the new graph one block later. With
/// `with_a_last_call`, the commit itself removes such a node, so the block the renderer takes it in
/// is still the old graph's.
fn starts_at_its_first_frame(after_a_last_call: bool, with_a_last_call: bool) {
    const AHEAD: usize = 600;
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let block = Samples::new(BLOCK);
    let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    let mut publisher = TransportPublisher::new(start);
    let mut parts = Graph::<f32>::builder()
        .workers(0)
        .sample_rate(SampleRate::HZ_48000)
        .max_block(tutti_graph::MaxBlock::new(block).unwrap())
        .build()
        .unwrap();
    let graph = &mut parts.graph;
    let renderer = &mut parts.renderer;
    let speaker = NodeKey::new(9);
    graph.add_output(speaker, ChannelMap::MONO).unwrap();
    let (before, within) = (NodeKey::new(1), NodeKey::new(4));
    graph.add(before, NodeWithLastCall).unwrap();
    graph.add(within, NodeWithLastCall).unwrap();
    graph.commit().unwrap();
    render(renderer);
    if after_a_last_call {
        graph.remove(before).unwrap();
        graph.commit().unwrap();
        render(renderer);
    }

    let metrics = graph.metrics().clone();
    let reachable = || Frame::new(metrics.frames_rendered());
    let play = Command::Play { at: At::NextBlock };
    publisher.command(play, reachable()).unwrap();

    let heard = Arc::new(FirstPlayingFrame {
        frame: AtomicU64::new(u64::MAX),
        beat: AtomicU64::new(0),
    });
    let (counter, _losses) = shared_counter();
    let mut collector = arc_lend::Collector::new();
    let config = tutti_graph::RenderConfig::default();
    let mut cx = tutti_graph_node::PrepareContext::new(&config, &mut collector);
    let transport = SyncedTransport::new(&publisher, counter, &mut cx).unwrap();
    let follower = NodeKey::new(2);
    let latency_node = NodeKey::new(3);
    let follower_node = Follower(Some(transport), Arc::clone(&heard));
    graph.add(follower, follower_node).unwrap();
    graph.add(latency_node, NodeWithLatency(AHEAD)).unwrap();
    graph.connect_audio(follower, latency_node).unwrap();
    graph.connect_audio(latency_node, speaker).unwrap();
    if with_a_last_call {
        graph.remove(within).unwrap();
    }
    let latency = graph.topology().timing().alignment().get();
    assert_eq!(latency, Samples::new(AHEAD));
    publisher
        .change_latency(latency, reachable, || graph.commit())
        .unwrap();
    for _ in 0..6 {
        render(renderer);
    }

    let frame = heard.frame.load(Ordering::Relaxed);
    assert_ne!(frame, u64::MAX, "the song plays");
    let beat = Beat::new(f64::from_bits(heard.beat.load(Ordering::Relaxed)));
    assert_eq!(
        beat,
        Beat::ZERO,
        "the first frame heard of the song, {frame}, is its first"
    );
}

#[test]
fn a_waiting_play_starts_whole_behind_a_new_latency() {
    starts_at_its_first_frame(false, false);
}

#[test]
fn a_waiting_play_starts_whole_after_a_removed_node_had_its_last_call() {
    starts_at_its_first_frame(true, false);
}

#[test]
fn a_waiting_play_starts_whole_when_the_commit_removes_a_node_with_a_last_call() {
    starts_at_its_first_frame(false, true);
}

#[test]
fn a_waiting_play_starts_whole_when_both_commits_remove_a_node_with_a_last_call() {
    starts_at_its_first_frame(true, true);
}

/// A patch keeps the latency at `latency`: it takes a follower out and puts another in its place,
/// and Play is given right after. The new follower computes the first frame of the song. The flags
/// are as for `starts_at_its_first_frame`.
fn a_play_after_a_patch_starts_whole(
    latency: usize,
    after_a_last_call: bool,
    with_a_last_call: bool,
) {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let block = Samples::new(BLOCK);
    let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    let mut publisher = TransportPublisher::new(start);
    let mut parts = Graph::<f32>::builder()
        .workers(0)
        .sample_rate(SampleRate::HZ_48000)
        .max_block(tutti_graph::MaxBlock::new(block).unwrap())
        .build()
        .unwrap();
    let graph = &mut parts.graph;
    let renderer = &mut parts.renderer;
    let mut collector = arc_lend::Collector::new();
    let config = tutti_graph::RenderConfig::default();
    let mut cx = tutti_graph_node::PrepareContext::new(&config, &mut collector);
    let mut follower = |publisher: &TransportPublisher| {
        let (counter, _losses) = shared_counter();
        let transport = SyncedTransport::new(publisher, counter, &mut cx).unwrap();
        let heard = Arc::new(FirstPlayingFrame {
            frame: AtomicU64::new(u64::MAX),
            beat: AtomicU64::new(0),
        });
        (Follower(Some(transport), Arc::clone(&heard)), heard)
    };

    let speaker = NodeKey::new(9);
    graph.add_output(speaker, ChannelMap::MONO).unwrap();
    let (before, within) = (NodeKey::new(1), NodeKey::new(4));
    graph.add(before, NodeWithLastCall).unwrap();
    graph.add(within, NodeWithLastCall).unwrap();
    let (old, new, latency_node) = (NodeKey::new(2), NodeKey::new(5), NodeKey::new(3));
    graph.add(old, follower(&publisher).0).unwrap();
    // What the followers feed, so that each computes `latency` frames ahead.
    let sink = if latency == 0 {
        speaker
    } else {
        graph.add(latency_node, NodeWithLatency(latency)).unwrap();
        graph.connect_audio(latency_node, speaker).unwrap();
        latency_node
    };
    graph.connect_audio(old, sink).unwrap();
    let metrics = graph.metrics().clone();
    let reachable = || Frame::new(metrics.frames_rendered());
    publisher
        .change_latency(Samples::new(latency), reachable, || graph.commit())
        .unwrap();
    for _ in 0..3 {
        render(renderer);
    }
    if after_a_last_call {
        graph.remove(before).unwrap();
        publisher
            .change_latency(Samples::new(latency), reachable, || graph.commit())
            .unwrap();
        render(renderer);
    }

    let (node, heard) = follower(&publisher);
    graph.remove(old).unwrap();
    graph.add(new, node).unwrap();
    graph.connect_audio(new, sink).unwrap();
    if with_a_last_call {
        graph.remove(within).unwrap();
    }
    publisher
        .change_latency(Samples::new(latency), reachable, || graph.commit())
        .unwrap();
    let play = Command::Play { at: At::NextBlock };
    publisher.command(play, reachable()).unwrap();
    for _ in 0..8 {
        render(renderer);
    }

    let frame = heard.frame.load(Ordering::Relaxed);
    assert_ne!(frame, u64::MAX, "the song plays");
    let beat = Beat::new(f64::from_bits(heard.beat.load(Ordering::Relaxed)));
    assert_eq!(
        beat,
        Beat::ZERO,
        "the first frame heard of the song, {frame}, is its first"
    );
}

#[test]
fn a_play_after_a_patch_at_no_latency_starts_whole() {
    for (after, with) in [(false, false), (true, false), (false, true), (true, true)] {
        println!("after a last call: {after}, with one: {with}");
        a_play_after_a_patch_starts_whole(0, after, with);
    }
}

#[test]
fn a_play_after_a_patch_at_a_constant_latency_starts_whole() {
    for (after, with) in [(false, false), (true, false), (false, true), (true, true)] {
        println!("after a last call: {after}, with one: {with}");
        a_play_after_a_patch_starts_whole(600, after, with);
    }
}
