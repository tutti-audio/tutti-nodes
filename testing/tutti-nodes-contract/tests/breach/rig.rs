//! A node, what drives it, and the graph it is rendered in.

use tutti_buffers::{ChannelMap, MaxBlock};
use tutti_events::Timed;
use tutti_graph::{
    AudioInput, AudioOutput, Declaration, Graph, Io, Node, NodeKey, Port, PrepareContext,
    PrepareError, Processor, Wire,
};
use tutti_graph_node::{EventOutput, FixedRate};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

/// The largest block of every graph.
pub(crate) const BLOCK: usize = 64;

/// The frames the signals sound for. It ends inside a block, so a node with a ring-out starts it in
/// a call with sound.
const BURST: u64 = 1_000;

/// The frames every render has at least, and at least has after the last message of a case.
const SHORTEST: usize = 4_096;

/// The frames a node has to report idle in.
const LONGEST: usize = 48_000 * 120;

/// The skipped calls a render goes on for: the frames after a report that are compared, longer than
/// any delay between two echoes of a case.
const SKIPS: u64 = 256;

/// What a signal input hears for the first [`BURST`] frames, before it falls silent.
#[derive(Clone, Copy)]
pub(crate) enum Signal {
    /// Noise of this amplitude.
    Noise(f32),
    /// This level on every frame: a gate, or a pressure.
    Level(f32),
}

/// A node, and what drives it.
pub(crate) struct Case {
    pub(crate) name: &'static str,
    pub(crate) make: Box<dyn Fn() -> Made>,
    /// What each of the first audio inputs hears. The inputs after them are not wired.
    pub(crate) signals: Vec<Signal>,
    /// The messages sent to the event input, at frames of the render.
    pub(crate) events: Vec<Timed<Ump>>,
}

/// A node, and what an app does to its cells when the signals fall silent.
pub(crate) struct Made {
    pub(crate) node: Box<dyn Node<f32>>,
    pub(crate) stop: Box<dyn Fn()>,
}

/// A node with nothing to do to its cells.
pub(crate) fn plain(node: impl Node<f32> + 'static) -> Made {
    Made {
        node: Box::new(node),
        stop: Box::new(|| {}),
    }
}

/// A node whose cells `stop` writes when the signals fall silent.
pub(crate) fn stopped(node: impl Node<f32> + 'static, stop: impl Fn() + 'static) -> Made {
    Made {
        node: Box::new(node),
        stop: Box::new(stop),
    }
}

/// A case of signal inputs.
pub(crate) fn case(
    name: &'static str,
    signals: &[Signal],
    make: impl Fn() -> Made + 'static,
) -> Case {
    Case {
        name,
        make: Box::new(make),
        signals: signals.to_vec(),
        events: Vec::new(),
    }
}

/// A node woken on every block while `always`.
struct Woken {
    node: Box<dyn Node<f32>>,
    always: bool,
}

struct WokenProcessor {
    processor: Box<dyn Processor<f32>>,
    always: bool,
}

impl Node<f32> for Woken {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let (declaration, processor) = self.node.prepare(cx)?;
        let always = self.always;
        Ok((declaration, Box::new(WokenProcessor { processor, always })))
    }
}

impl Processor<f32> for WokenProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        self.processor.process(io);
    }

    fn wakes(&mut self, output_frame: Frame, block_frames: Samples) -> bool {
        self.processor.wakes(output_frame, block_frames) || self.always
    }
}

/// The source of one signal input.
struct Source {
    signal: Signal,
    map: ChannelMap,
}

struct SourceProcessor {
    signal: Signal,
    out: AudioOutput,
}

impl Node<f32> for Source {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let out = ports.audio_output(self.map);
        let signal = self.signal;
        Ok((ports, Box::new(SourceProcessor { signal, out })))
    }
}

impl Processor<f32> for SourceProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let first = io.output_frame().get();
        {
            let (_, mut outputs) = io.audio();
            let mut out = outputs.get_mut(self.out);
            for channel in 0..out.channels().count() {
                for (n, x) in out.plane_mut(channel).iter_mut().enumerate() {
                    let frame = first + n as u64;
                    *x = match self.signal {
                        _ if frame >= BURST => 0.0,
                        Signal::Level(level) => level,
                        Signal::Noise(amplitude) => {
                            // A fixed hash of the frame and the channel, in -1..1.
                            let hash = (frame * 2 + channel as u64 + 1)
                                .wrapping_mul(0x9E37_79B9_7F4A_7C15);
                            amplitude * ((hash >> 40) as f32 / (1u32 << 23) as f32 - 1.0)
                        }
                    };
                }
            }
        }
        if first >= BURST {
            io.silence_audio_output(self.out);
        }
    }
}

/// The source of the messages of a case.
struct Sender(Vec<Timed<Ump>>);

struct SenderProcessor {
    events: Vec<Timed<Ump>>,
    out: EventOutput,
}

impl Node<f32> for Sender {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let rate = FixedRate::new(256).ok_or_else(|| PrepareError::failed("no rate"))?;
        let out = ports.event_output(rate);
        let events = self.0.clone();
        Ok((ports, Box::new(SenderProcessor { events, out })))
    }
}

impl Processor<f32> for SenderProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let first = io.output_frame().get() as usize;
        let frames = io.block_frames().get();
        let mut out = io.event_output(self.out);
        for event in &self.events {
            let at = event.offset.get();
            if (first..first + frames).contains(&at) {
                out.push_at(Samples::new(at - first), event.value)
                    .expect("the message fits the port");
            }
        }
    }
}

/// What one render gave.
pub(crate) struct Rendered {
    /// Every plane of every output of the node, in the order of the ports.
    pub(crate) planes: Vec<Vec<f32>>,
    pub(crate) breaches: u64,
    pub(crate) skipped: u64,
}

/// Renders `case`, the node woken on every block when `always`, for `frames` frames, or when that is
/// `None` until the node has been skipped [`SKIPS`] times.
pub(crate) fn render(case: &Case, always: bool, frames: Option<usize>) -> Rendered {
    let parts = Graph::<f32>::builder()
        .max_block(MaxBlock::new(Samples::new(BLOCK)).expect("a block"))
        .workers(0)
        .build()
        .expect("a graph");
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);
    let Made { node, stop } = (case.make)();
    let key = NodeKey::new(1);
    let declaration = graph
        .add(key, Woken { node, always })
        .unwrap_or_else(|error| panic!("{}: {error}", case.name));
    let inputs: Vec<(AudioInput, ChannelMap)> = declaration
        .audio_inputs()
        .iter()
        .map(|(port, map)| (port, *map))
        .collect();
    for (at, (&signal, (input, map))) in case.signals.iter().zip(inputs).enumerate() {
        let from = NodeKey::new(100 + at as u64);
        let source = graph.add(from, Source { signal, map }).expect("a source");
        let [out] = source.audio_outputs().indices().expect("one output");
        graph
            .connect(Wire::audio(Port::new(from, out), Port::new(key, input)))
            .expect("a signal wire");
    }
    if !case.events.is_empty() {
        let from = NodeKey::new(99);
        let sender = graph
            .add(from, Sender(case.events.clone()))
            .expect("a sender");
        let [out] = sender.event_outputs().indices().expect("one output");
        let [input] = declaration
            .event_inputs()
            .indices()
            .expect("one event input");
        graph
            .connect(Wire::event(Port::new(from, out), Port::new(key, input)))
            .expect("an event wire");
    }
    let mut heard = Vec::new();
    for (at, (port, map)) in declaration.audio_outputs().iter().enumerate() {
        let sink = NodeKey::new(200 + at as u64);
        let output = graph.add_output(sink, *map).expect("an output");
        graph
            .connect(Wire::audio(Port::new(key, port), output))
            .expect("an output wire");
        heard.push((sink, vec![Vec::new(); map.channels().count()]));
    }
    graph.commit().expect("a plan");
    let last_message = case.events.iter().map(|event| event.offset.get()).max();
    let shortest = SHORTEST.max(last_message.map_or(0, |at| at + SHORTEST));
    let mut rendered = 0;
    loop {
        match frames {
            Some(frames) if rendered >= frames => break,
            None if rendered >= shortest && graph.metrics().skipped_calls() >= SKIPS => break,
            None if rendered >= LONGEST => break,
            _ => {}
        }
        // The first block that starts after the burst.
        if rendered as u64 >= BURST && ((rendered - BLOCK) as u64) < BURST {
            stop();
        }
        renderer.render(Samples::new(BLOCK), |_, sink, planes| {
            if let Some((_, channels)) = heard.iter_mut().find(|(key, _)| *key == sink) {
                for (channel, samples) in channels.iter_mut().enumerate() {
                    samples.extend_from_slice(planes.plane(channel));
                }
            }
        });
        rendered += BLOCK;
    }
    Rendered {
        planes: heard.into_iter().flat_map(|(_, planes)| planes).collect(),
        breaches: graph
            .node_metrics(key)
            .expect("the node is there")
            .idle_breaches(),
        skipped: graph.metrics().skipped_calls(),
    }
}

/// What is wrong with the idle reports of `case`, if anything is.
pub(crate) fn fault(case: &Case) -> Option<String> {
    let skipping = render(case, false, None);
    if skipping.skipped < SKIPS {
        return Some(format!("{}: never idle", case.name));
    }
    if skipping.planes.iter().flatten().all(|&x| x == 0.0) {
        return Some(format!("{}: made no sound", case.name));
    }
    let frames = skipping.planes.first().map_or(0, Vec::len);
    let called = render(case, true, Some(frames));
    let differs = skipping
        .planes
        .iter()
        .zip(&called.planes)
        .enumerate()
        .find_map(|(plane, (skipped, called))| {
            let at = skipped.iter().zip(called).position(|(a, b)| a != b)?;
            Some(format!(
                "{}: plane {plane} frame {at}: {:e} with the idle node skipped, {:e} with it called",
                case.name, skipped[at], called[at]
            ))
        });
    if skipping.breaches != 0 {
        return Some(format!(
            "{}: {} idle breaches; {differs:?}",
            case.name, skipping.breaches
        ));
    }
    differs
}

/// Panics with the fault of every case that has one.
pub(crate) fn assert_honest(cases: Vec<Case>) {
    let faults: Vec<String> = cases.iter().filter_map(fault).collect();
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

/// A node that reports idle and goes on writing sound.
struct Liar;

struct LiarProcessor(AudioOutput);

impl Node<f32> for Liar {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let out = ports.audio_output(ChannelMap::MONO);
        Ok((ports, Box::new(LiarProcessor(out))))
    }
}

impl Processor<f32> for LiarProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        {
            let (_, mut outputs) = io.audio();
            outputs.get_mut(self.0).plane_mut(0).fill(0.5);
        }
        io.report_idle();
    }
}

#[test]
fn a_node_that_reports_idle_over_sound_is_found() {
    let found = fault(&case("liar", &[], || plain(Liar))).expect("a fault");
    assert!(found.contains("with it called"), "{found}");
    #[cfg(debug_assertions)]
    assert!(found.contains("1 idle breaches"), "{found}");
}
