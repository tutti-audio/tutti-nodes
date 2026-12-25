//! The node in a graph: a change of latency, a removal, and idling.

use crate::rig::*;
use assert_no_alloc::assert_no_alloc;
use tutti_buffers::{ChannelMap, MaxBlock};
use tutti_graph::{Graph, NodeKey, Port, Renderer, Wire};
use tutti_graph_node::{
    Declaration, Io, Node, PrepareContext, PrepareError, Processor, RenderConfig,
};
use tutti_nodes_clip::{Clip, Publisher};
use tutti_units::{Latency, Samples};

const BLOCK: usize = 512;

/// A silent source that declares a latency.
struct Late(Latency);

struct Silent(tutti_graph_node::AudioOutput);

impl Node<f32> for Late {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        declaration.set_latency(self.0);
        Ok((declaration, Box::new(Silent(out))))
    }
}

impl Processor<f32> for Silent {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.audio_output(self.0).plane_mut(0).fill(0.0);
    }
}

/// A graph with a clip of a mono ramp on beat 0 wired to its output, the transport playing.
struct Playing {
    graph: Graph<f32>,
    renderer: Renderer<f32>,
    speaker: Port<tutti_graph_node::AudioInput>,
    out: Vec<f64>,
}

const CLIP: NodeKey = NodeKey::new(1);

impl Playing {
    fn new() -> Self {
        let parts = Graph::<f32>::builder()
            .max_block(MaxBlock::new(Samples::new(BLOCK)).unwrap())
            .workers(0)
            .build()
            .unwrap();
        let (mut graph, renderer) = (parts.graph, parts.renderer);
        let transport = Publisher::new(playing(0, 0.0));
        let (node, mut handle) =
            Clip::<f32>::new(&RenderConfig::default(), ChannelMap::MONO, &transport);
        handle.set(ramp_clip(0.0)).unwrap();
        let [out] = graph
            .add(CLIP, node)
            .map_err(|error| error.to_string())
            .unwrap()
            .audio_outputs()
            .indices()
            .unwrap();
        let speaker = graph.add_output(NodeKey::new(9), ChannelMap::MONO).unwrap();
        graph
            .connect(Wire::audio(Port::new(CLIP, out), speaker))
            .unwrap();
        graph.commit().unwrap();
        Self {
            graph,
            renderer,
            speaker,
            out: Vec::new(),
        }
    }

    fn render(&mut self, blocks: usize) {
        let out = &mut self.out;
        for _ in 0..blocks {
            out.reserve(BLOCK);
            let renderer = &mut self.renderer;
            assert_no_alloc(|| {
                renderer.render(Samples::new(BLOCK), |_, _, planes| {
                    out.extend(planes.plane(0).iter().map(|&x| f64::from(x)));
                });
            });
        }
    }
}

/// A latent node committed beside a playing clip moves its output frame by 100: the clip
/// crossfades from what it had composed to what the new frames read, which the graph delays by
/// the same 100.
#[test]
fn a_latent_node_committed_beside_a_clip_is_spliced() {
    let mut playing = Playing::new();
    playing.render(2);
    let latency = 100;
    let late = NodeKey::new(2);
    let [out] = playing
        .graph
        .add(late, Late(Latency::new(Samples::new(latency)).unwrap()))
        .map_err(|error| error.to_string())
        .unwrap()
        .audio_outputs()
        .indices()
        .unwrap();
    playing
        .graph
        .connect(Wire::audio(Port::new(late, out), playing.speaker))
        .unwrap();
    playing.graph.commit().unwrap();
    playing.render(2);
    let at = 2 * BLOCK;
    check(&playing.out, 0..at, |n| ramp(n, 0));
    // Its frames come out `latency` later than the block that made them.
    check(&playing.out, at + latency..at + latency + 200, |n| {
        let k = n - at - latency;
        mix(ramp(at + k, 0), ramp(at + latency + k, 0), k)
    });
}

#[test]
fn a_clip_removed_from_a_graph_fades() {
    let mut playing = Playing::new();
    playing.render(2);
    playing.graph.remove(CLIP).unwrap();
    playing.graph.commit().unwrap();
    playing.render(2);
    let at = 2 * BLOCK;
    check(&playing.out, at..at + 2 * BLOCK, |n| {
        tail(ramp(n, 0), n - at)
    });
}

/// Playing, it never reports idle, not even outside its window; stopped, it does once the fade is
/// done, and a skipped node wakes for the next transport.
#[test]
fn a_stopped_clip_idles_and_wakes_for_a_play() {
    let mut rig = Rig::mono(playing(0, 0.0), ramp_clip(1.0));
    rig.to(200);
    assert!(!rig.node.has_reported_idle());
    rig.node.honour_idle(true);
    rig.publish(stopped(1.0));
    rig.block(64);
    assert!(rig.node.has_reported_idle());
    rig.block(64);
    assert!(rig.node.is_skipped());
    rig.publish(playing(rig.frame(), 1.0));
    let at = rig.frame();
    rig.block(64);
    assert!(!rig.node.is_skipped());
    check(rig.mono_out(), at..at + 64, |n| ramp(n - at, 0));
}
