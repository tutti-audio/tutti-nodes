//! Recording a take and playing it where it was played, on the public API alone.
//!
//! An [`AudioTap`] is the recorder: it stamps what it copies with the output frame, and the app
//! drains it. A [`Clip`] plays the take back. The transport has no recording flag, so what the
//! app records from and to is its own to keep:
//!
//! - **Punch in and out** are beats. [`Transport::next_frame_at`] gives the frame each falls on.
//! - **Latency** is the app's to state: what the player did against output frame `f` reaches the
//!   tap stamped `f + latency`, so the take is kept by stamps that much later.
//! - **Loop takes** are split at the frames [`Transport::jumps_between`] gives, and each pass is
//!   placed at the beat its first frame was played at.
//! - **A full tap** drops frames and counts them in [`AudioTapReader::losses`]. The frames that
//!   did arrive stay in place, since each is filed by its stamp.
//!
//! Both punch frames come from one transport snapshot. An app that edits the transport while it
//! records asks each new snapshot for its frames.
//!
//! `cargo run -p tutti-nodes-clip --example record`

use std::error::Error;
use std::sync::Arc;
use tutti_buffers::{AudioBuf, ChannelMap, Interleaved, MaxBlock, Planes, PlanesMut};
use tutti_dsp_sample::SampleLayout;
use tutti_graph::{Graph, NodeKey, Port, Renderer, Wire};
use tutti_graph_node::{AudioInput, RenderConfig};
use tutti_nodes_clip::{Clip, ClipAudio, ClipValue, Publisher};
use tutti_nodes_inlet::{Inlet, InletWriter};
use tutti_nodes_tap::{AudioTap, AudioTapReader, Pull};
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, LoopRegion, Machine, StopMode, Transport};
use tutti_units::{Beat, Bpm, Frame, Losses, SampleRate, Samples};

pub(crate) const BLOCK: usize = 512;
/// What the app states for its device: the frames from an output frame to the arrival of what was
/// played against it.
pub(crate) const LATENCY: u64 = 300;
/// The beats the player punches in and out on. The loop is beats 1 to 3, so the take wraps.
const IN: Beat = Beat::new(2.0);
const OUT: Beat = Beat::new(1.5);

/// What the player does against output frame `frame`: a figure that says which frame it was.
pub(crate) fn performed(frame: u64, channel: usize) -> f32 {
    let value = (frame % 65_521 + 1) as f32 / 65_536.0;
    if channel == 0 { value } else { -value }
}

/// One pass of the loop: the beat it starts on and what was played from there.
type Pass = (Beat, AudioBuf<f32>);

/// The app's side of one recording: the tap's reader and the take it files into.
struct Recorder {
    reader: AudioTapReader<f32>,
    /// The punch frames.
    from: Frame,
    to: Frame,
    /// The frames from `from` to `to`, silent where nothing arrived.
    take: AudioBuf<f32>,
}

impl Recorder {
    fn new(reader: AudioTapReader<f32>, from: Frame, to: Frame) -> Result<Self, Box<dyn Error>> {
        let silence = vec![0.0; 2 * (to.get() - from.get()) as usize];
        let silence = Planes::new(&silence, ChannelMap::STEREO.channels())?;
        Ok(Self {
            reader,
            from,
            to,
            take: AudioBuf::from_planes(SampleRate::HZ_48000, silence),
        })
    }

    /// Takes what the tap holds. Call it often enough that the tap's ring does not fill.
    fn drain(&mut self) -> Result<(), Box<dyn Error>> {
        let mut block = [0.0; 2 * BLOCK];
        loop {
            let into = PlanesMut::new(&mut block, ChannelMap::STEREO.channels())?;
            let Pull::Ready(span) = self.reader.pull(into) else {
                return Ok(());
            };
            for i in 0..span.frames.get() {
                // The frame of the take this stamp is, if it is between the punches.
                let stamp = span.start.get() + i as u64;
                let Some(at) = stamp.checked_sub(self.from.get() + LATENCY) else {
                    continue;
                };
                let mut take = self.take.as_planes_mut();
                for channel in 0..2 {
                    if let Some(sample) = take.plane_mut(channel).get_mut(at as usize) {
                        *sample = block[channel * BLOCK + i];
                    }
                }
            }
        }
    }

    /// The take as one stretch a pass of the loop, each with the beat it starts on.
    fn passes(&self, transport: &Transport) -> Result<Vec<Pass>, Box<dyn Error>> {
        let mut cuts = vec![self.from];
        let mut look = self.from + Samples::new(1);
        loop {
            let jumps = transport.jumps_between(look, self.to);
            cuts.extend_from_slice(jumps.frames());
            // A long take has more jumps than one answer lists.
            match jumps.frames().last() {
                Some(&last) if jumps.total() > jumps.frames().len() as u64 => {
                    look = last + Samples::new(1);
                }
                _ => break,
            }
        }
        cuts.push(self.to);
        cuts.windows(2)
            .map(|pass| {
                let span = (pass[0].get() - self.from.get()) as usize
                    ..(pass[1].get() - self.from.get()) as usize;
                let planes = self.take.as_planes().slice(span);
                let audio = AudioBuf::from_planes(SampleRate::HZ_48000, planes);
                Ok((transport.position_at(pass[0]).beat, audio))
            })
            .collect()
    }
}

/// A recording played back.
pub(crate) struct Played {
    /// The punch frames, as frames of the song played from the top.
    pub(crate) from: u64,
    pub(crate) to: u64,
    /// The output of the playback, from the frame the song's beat 0 was played on.
    pub(crate) out: Vec<[f32; 2]>,
    /// The frames the tap refused.
    pub(crate) lost: Losses,
}

/// Records from [`IN`] to [`OUT`] over a loop, with a tap of `ring` frames drained every
/// `drain_every` blocks, then plays the take as clips.
pub(crate) fn record_and_play(ring: Samples, drain_every: usize) -> Result<Played, Box<dyn Error>> {
    let (mut app, reader) = App::new(ring)?;
    let region = LoopRegion::new(Beat::new(1.0), Beat::new(3.0)).ok_or("a loop")?;
    app.send(Command::Loop {
        region: Some(region),
        at: At::NextBlock,
    })?;
    app.send(Command::Play { at: At::NextBlock })?;

    // The punches, asked of the transport that will be recorded over.
    let transport = app.machine.transport().clone();
    let from = transport
        .next_frame_at(IN, Frame::new(app.now))
        .ok_or("no punch in")?;
    let to = transport.next_frame_at(OUT, from).ok_or("no punch out")?;
    let mut recorder = Recorder::new(reader, from, to)?;
    let mut block = 0;
    while app.now < to.get() + LATENCY {
        app.render()?;
        block += 1;
        if block % drain_every == 0 {
            recorder.drain()?;
        }
    }
    recorder.drain()?;
    // What the app tells its user: the take has holes if this is not zero.
    let lost = recorder.reader.losses();

    // Back to the top, with a clip a pass where the pass was played.
    app.send(Command::Stop {
        at: At::NextBlock,
        mode: StopMode::Stop,
    })?;
    app.send(Command::Seek {
        to: Beat::new(0.0),
        at: At::NextBlock,
    })?;
    for (key, (start, audio)) in (2..).zip(recorder.passes(&transport)?) {
        let (node, mut handle) =
            Clip::<f32>::new(&RenderConfig::default(), ChannelMap::STEREO, &app.transport);
        let layout = SampleLayout::new(audio.frames())?;
        let audio = ClipAudio::Float(Arc::new(audio));
        handle.set(ClipValue::new(audio, layout, start))?;
        let key = NodeKey::new(key);
        let declared = app.graph.add(key, node).map_err(|e| e.to_string())?;
        let [out] = declared.audio_outputs().indices()?;
        app.graph
            .connect(Wire::audio(Port::new(key, out), app.speaker))?;
    }
    app.graph.commit()?;
    app.render()?;
    let top = app.now as usize;
    app.send(Command::Play { at: At::NextBlock })?;
    while app.now < top as u64 + to.get() + BLOCK as u64 {
        app.render()?;
    }
    Ok(Played {
        from: from.get(),
        to: to.get(),
        out: app.out.split_off(top),
        lost,
    })
}

// The rest is the app's plumbing: a graph, a transport and the device's input.

struct App {
    graph: Graph<f32>,
    renderer: Renderer<f32>,
    speaker: Port<AudioInput>,
    /// Stands for the device's input: the app pushes what arrives, block by block.
    input: InletWriter<f32>,
    machine: Machine,
    transport: Publisher<Transport>,
    /// The output frames rendered.
    now: u64,
    out: Vec<[f32; 2]>,
}

impl App {
    /// A graph of an input wired into a tap whose ring holds `ring` frames.
    fn new(ring: Samples) -> Result<(Self, AudioTapReader<f32>), Box<dyn Error>> {
        let parts = Graph::<f32>::builder()
            .max_block(MaxBlock::new(Samples::new(BLOCK)).ok_or("a block")?)
            .build()?;
        let mut graph = parts.graph;
        let speaker = graph.add_output(NodeKey::new(u64::MAX), ChannelMap::STEREO)?;
        let (inlet, input) = Inlet::new(
            ChannelMap::STEREO,
            Samples::new(BLOCK),
            SampleRate::HZ_48000,
        );
        let (tap, reader) = AudioTap::new(ChannelMap::STEREO, ring);
        let (source, sink) = (NodeKey::new(0), NodeKey::new(1));
        let declared = graph.add(source, inlet).map_err(|e| e.to_string())?;
        let [from] = declared.audio_outputs().indices()?;
        let declared = graph.add(sink, tap).map_err(|e| e.to_string())?;
        let [to] = declared.audio_inputs().indices()?;
        graph.connect(Wire::audio(Port::new(source, from), Port::new(sink, to)))?;
        graph.commit()?;
        let transport = Transport::new(
            TempoMap::constant(Bpm::new(120.0).ok_or("a tempo")?),
            Default::default(),
            SampleRate::HZ_48000,
            Samples::new(BLOCK),
        );
        let app = Self {
            graph,
            renderer: parts.renderer,
            speaker,
            input,
            transport: Publisher::new(transport.clone()),
            machine: Machine::new(transport),
            now: 0,
            out: Vec::new(),
        };
        Ok((app, reader))
    }

    /// Sends a command, applies it on the frame of the next block, and publishes the transport.
    fn send(&mut self, command: Command) -> Result<(), Box<dyn Error>> {
        let now = Frame::new(self.now);
        self.machine.command(command, now)?;
        if let Some(transport) = self.machine.advance(now) {
            self.transport.publish(transport.clone());
        }
        Ok(())
    }

    /// Renders a block, its input first.
    fn render(&mut self) -> Result<(), Box<dyn Error>> {
        let arriving: Vec<f32> = (self.now..self.now + BLOCK as u64)
            .flat_map(|n| {
                let played = n.checked_sub(LATENCY);
                [0, 1].map(|channel| played.map_or(0.0, |f| performed(f, channel)))
            })
            .collect();
        let arriving = Interleaved::new(&arriving, ChannelMap::STEREO.channels())?;
        self.input
            .push(arriving)
            .map_err(|_| "the input ring is full")?;
        self.renderer.render(Samples::new(BLOCK), |_, _, planes| {
            let (left, right) = (planes.plane(0), planes.plane(1));
            self.out
                .extend(left.iter().zip(right).map(|(&l, &r)| [l, r]));
        });
        self.now += BLOCK as u64;
        self.graph.reclaim();
        Ok(())
    }
}

pub(crate) fn main() -> Result<(), Box<dyn Error>> {
    let played = record_and_play(Samples::new(8 * BLOCK), 4)?;
    let in_place = (played.from..played.to)
        .filter(|&f| played.out[f as usize] == [performed(f, 0), performed(f, 1)])
        .count() as u64;
    println!(
        "{in_place} of {} frames came out where they were played; the tap lost {}",
        played.to - played.from,
        played.lost.lost,
    );
    Ok(())
}
