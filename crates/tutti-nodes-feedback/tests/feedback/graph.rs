//! Loops in a real graph: the echoes of a loop through a gain, and the same graph rendered on one
//! participant and on many.

use std::collections::BTreeMap;
use tutti_buffers::ChannelMap;
use tutti_graph::{
    AudioInput, AudioOutput, Declaration, Graph, Io, MaxBlock, Node, NodeKey, Port, PrepareContext,
    PrepareError, Processor, Renderer, Samples, Wire,
};
use tutti_nodes_feedback::feedback;

/// The largest block of the graphs.
const BLOCK: usize = 64;

/// A mono source of `signal(frame)`.
struct Source(fn(u64) -> f64);

struct SourceProcessor {
    signal: fn(u64) -> f64,
    out: AudioOutput,
}

impl Node<f64> for Source {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut ports = Declaration::new();
        let out = ports.audio_output(ChannelMap::MONO);
        Ok((
            ports,
            Box::new(SourceProcessor {
                signal: self.0,
                out,
            }),
        ))
    }
}

impl Processor<f64> for SourceProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let first = io.output_frame().get();
        let (_, mut outputs) = io.audio();
        for (n, x) in outputs
            .get_mut(self.out)
            .plane_mut(0)
            .iter_mut()
            .enumerate()
        {
            *x = (self.signal)(first + n as u64);
        }
    }
}

/// `y = g * x`.
struct Gain(f64);

struct GainProcessor {
    gain: f64,
    input: AudioInput,
    out: AudioOutput,
}

impl Node<f64> for Gain {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.audio_input(ChannelMap::MONO);
        let out = ports.audio_output(ChannelMap::MONO);
        Ok((
            ports,
            Box::new(GainProcessor {
                gain: self.0,
                input,
                out,
            }),
        ))
    }
}

impl Processor<f64> for GainProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut block = io.audio_block(self.input, self.out);
        let (input, mut out) = block.split();
        for (y, x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            *y = self.gain * *x;
        }
    }
}

/// Adds `node` under `key` and returns its declaration.
fn add(graph: &mut Graph<f64>, key: u64, node: impl Node<f64> + 'static) -> Declaration {
    graph.add(NodeKey::new(key), Box::new(node)).unwrap()
}

/// The one audio output of node `key`, as a wire source.
fn output_port(key: u64, declaration: &Declaration) -> Port<AudioOutput> {
    let [out] = declaration.audio_outputs().indices().unwrap();
    Port::new(NodeKey::new(key), out)
}

/// The one audio input of node `key`, as a wire sink.
fn input_port(key: u64, declaration: &Declaration) -> Port<AudioInput> {
    let [input] = declaration.audio_inputs().indices().unwrap();
    Port::new(NodeKey::new(key), input)
}

/// A loop added to a graph: the return's output.
struct Loop {
    returned: Port<AudioOutput>,
}

/// Adds a loop of `delay` frames through a gain of `gain`, fed `signal`, under the keys `base` (the
/// source), `base + 1` (the send), `base + 2` (the return) and `base + 3` (the gain). The signal and
/// the gain's output go into the send, and the return goes into the gain.
fn add_loop(
    graph: &mut Graph<f64>,
    base: u64,
    delay: usize,
    gain: f64,
    signal: fn(u64) -> f64,
) -> Loop {
    let (send, back) = feedback::<f64>(ChannelMap::MONO, Samples::new(delay)).expect("a delay");
    let source = add(graph, base, Source(signal));
    let send = add(graph, base + 1, send);
    let back = add(graph, base + 2, back);
    let gain = add(graph, base + 3, Gain(gain));
    let sink = input_port(base + 1, &send);
    graph
        .connect(Wire::audio(output_port(base, &source), sink))
        .unwrap();
    graph
        .connect(Wire::audio(output_port(base + 3, &gain), sink))
        .unwrap();
    graph
        .connect(Wire::audio(
            output_port(base + 2, &back),
            input_port(base + 3, &gain),
        ))
        .unwrap();
    Loop {
        returned: output_port(base + 2, &back),
    }
}

/// A graph for blocks of at most `BLOCK` frames over `workers` workers, and its renderer.
fn graph_and_renderer(workers: usize) -> (Graph<f64>, Renderer<f64>) {
    let parts = Graph::<f64>::builder()
        .max_block(MaxBlock::new(Samples::new(BLOCK)).unwrap())
        .workers(workers)
        .build()
        .unwrap();
    (parts.graph, parts.renderer)
}

/// Renders `total` frames in calls of the lengths in `cuts`, cycling through them, and returns the
/// bits of channel 0 of every output, by output key.
fn render(renderer: &mut Renderer<f64>, cuts: &[usize], total: usize) -> BTreeMap<u64, Vec<u64>> {
    let mut heard: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    let mut rendered = 0;
    for &cut in cuts.iter().cycle() {
        if rendered >= total {
            break;
        }
        let frames = cut.min(total - rendered);
        renderer.render(Samples::new(frames), |_, key, planes| {
            heard
                .entry(key.get())
                .or_default()
                .extend(planes.plane(0).iter().map(|x| x.to_bits()));
        });
        rendered += frames;
    }
    heard
}

/// 1 at frame 0, silence after.
fn impulse(frame: u64) -> f64 {
    f64::from(u8::from(frame == 0))
}

#[test]
fn a_loop_through_a_gain_of_a_half_echoes_the_impulse_at_each_multiple_of_the_delay() {
    const DELAY: usize = 100;
    const TOTAL: usize = 1_000;
    for cuts in [&[BLOCK][..], &[1], &[17], &[64, 3, 17]] {
        let (mut graph, mut renderer) = graph_and_renderer(0);
        let looped = add_loop(&mut graph, 10, DELAY, 0.5, impulse);
        let output = graph
            .add_output(NodeKey::new(99), ChannelMap::MONO)
            .unwrap();
        graph.connect(Wire::audio(looped.returned, output)).unwrap();
        graph.commit().unwrap();
        let heard = &render(&mut renderer, cuts, TOTAL)[&99];
        for (t, &x) in heard.iter().enumerate() {
            // The impulse comes back after one delay at 1, after two at 1/2, after k at 2^(1-k).
            let want = match (t % DELAY, t / DELAY) {
                (0, k @ 1..) => 0.5f64.powi(k as i32 - 1),
                _ => 0.0,
            };
            assert_eq!(x, want.to_bits(), "blocks {cuts:?}, frame {t}");
        }
    }
}

/// A pseudo-random signal of the frame, in -1 to 1, the same for every call.
fn noise(seed: u64, frame: u64) -> f64 {
    let mut x = frame.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ seed;
    x ^= x >> 29;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 32;
    (x % 2001) as f64 / 1000.0 - 1.0
}

/// What one of [`add_loops`]'s loops is made of.
struct Shape {
    delay: usize,
    gain: f64,
    signal: fn(u64) -> f64,
}

/// Four loops of different delays and gains, each fed its own noise, summed into one output and
/// each also heard alone.
fn add_loops(graph: &mut Graph<f64>) {
    let shapes = [
        Shape {
            delay: 64,
            gain: 0.7,
            signal: |t| noise(1, t),
        },
        Shape {
            delay: 100,
            gain: -0.45,
            signal: |t| noise(2, t),
        },
        Shape {
            delay: BLOCK + 1,
            gain: 0.9,
            signal: |t| noise(3, t),
        },
        Shape {
            delay: 256,
            gain: 0.33,
            signal: |t| noise(4, t),
        },
    ];
    let mix = graph
        .add_output(NodeKey::new(900), ChannelMap::MONO)
        .unwrap();
    for (n, shape) in shapes.into_iter().enumerate() {
        let Shape {
            delay,
            gain,
            signal,
        } = shape;
        let looped = add_loop(graph, 10 * (n as u64 + 1), delay, gain, signal);
        graph.connect(Wire::audio(looped.returned, mix)).unwrap();
        let alone = graph
            .add_output(NodeKey::new(901 + n as u64), ChannelMap::MONO)
            .unwrap();
        graph.connect(Wire::audio(looped.returned, alone)).unwrap();
    }
}

#[test]
fn loops_render_the_same_bits_on_one_participant_and_on_many() {
    const TOTAL: usize = 3_000;
    let cuts = [64, 1, 17, 64, 33, 5];
    let mut renders = Vec::new();
    for workers in [0, 1, 3, 7] {
        let (mut graph, mut renderer) = graph_and_renderer(workers);
        add_loops(&mut graph);
        graph.commit().unwrap();
        renders.push((workers, render(&mut renderer, &cuts, TOTAL)));
    }
    let (_, one) = &renders[0];
    assert_eq!(one.len(), 5);
    for heard in one.values() {
        assert_eq!(heard.len(), TOTAL);
        assert!(
            heard.iter().any(|&x| x != 0.0f64.to_bits()),
            "an output is silent"
        );
    }
    for (workers, many) in &renders[1..] {
        assert_eq!(
            one, many,
            "1 participant against {} workers and the caller",
            workers
        );
    }
}
