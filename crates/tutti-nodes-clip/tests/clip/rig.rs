//! A clip node driven block by block, the transports and audio it is given, and the figures the
//! tests expect.

use arc_lend::Publisher;
use assert_no_alloc::assert_no_alloc;
use std::sync::Arc;
use tutti_buffers::{AudioBuf, ChannelCount, ChannelMap, Float, Planes};
use tutti_dsp_sample::{SampleLayout, SamplePoint};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, AudioOutput, Node, OutputFrame, RenderConfig};
use tutti_music::MeterMap;
use tutti_nodes_clip::{Clip, ClipAudio, ClipHandle, ClipValue};
use tutti_tempo::{TempoMap, TempoPoint, Transition};
use tutti_timeline::{
    At, Command, LoopRegion, Machine, Playback, SecondsPerBeat, Segment, StopMode, TimeMap,
    Transport,
};
use tutti_units::{Beat, BeatDuration, Bpm, Frame, SampleRate, Samples, Seconds};

pub(crate) const RATE: SampleRate = SampleRate::HZ_48000;

/// The frames of a beat at 120 BPM.
pub(crate) const BEAT: usize = 24_000;

/// A stopped transport on `beat`, at 120 BPM.
pub(crate) fn stopped(beat: f64) -> Transport {
    transport(
        120.0,
        Playback::Stopped {
            beat: Beat::new(beat),
        },
    )
}

/// A transport that has been on `beat` since frame `since`, at 120 BPM.
pub(crate) fn playing(since: usize, beat: f64) -> Transport {
    transport(120.0, rolls(since, beat))
}

pub(crate) fn rolls(since: usize, beat: f64) -> Playback {
    Playback::Playing {
        since: Frame::new(since as u64),
        from: Beat::new(beat),
    }
}

pub(crate) fn transport(bpm: f64, playback: Playback) -> Transport {
    Transport::new(
        TempoMap::constant(Bpm::new(bpm).unwrap()),
        MeterMap::default(),
        RATE,
        Samples::new(512),
    )
    .with_playback(playback)
    .unwrap()
}

/// A stopped transport on beat 0 whose tempo ramps from 60 to 240 BPM over the first beat.
pub(crate) fn ramped() -> Transport {
    let point = |beat: f64, bpm: f64, transition| TempoPoint {
        beat: Beat::new(beat),
        tempo: Bpm::new(bpm).unwrap(),
        transition,
    };
    let tempo = TempoMap::new([
        point(0.0, 60.0, Transition::RampBeats { end: None }),
        point(1.0, 240.0, Transition::Step),
    ])
    .unwrap();
    Transport::new(tempo, MeterMap::default(), RATE, Samples::new(512))
}

/// One segment from source time 0, `slope` seconds of source a beat.
pub(crate) fn beat_map(slope: f64) -> TimeMap<Beat> {
    TimeMap::new([Segment {
        start: BeatDuration::new(0.0),
        source: Seconds::new(0.0),
        slope: SecondsPerBeat::new(slope).unwrap(),
    }])
    .unwrap()
}

pub(crate) fn looped(transport: Transport, from: f64, to: f64) -> Transport {
    transport
        .with_loop(LoopRegion::new(Beat::new(from), Beat::new(to)))
        .unwrap()
}

/// Frame `n` of channel `c` of the ramp: exact in an `f32` for every `n` below 65536.
pub(crate) fn ramp(n: usize, c: usize) -> f64 {
    c as f64 + (n + 1) as f64 / 65_536.0
}

/// `frames` frames of `channels` channels, frame `n` of channel `c` being `at(n, c)`.
pub(crate) fn audio<S: tutti_buffers::Sample>(
    frames: usize,
    channels: usize,
    at: impl Fn(usize, usize) -> S,
) -> Arc<AudioBuf<S>> {
    let samples: Vec<S> = (0..channels)
        .flat_map(|c| (0..frames).map(move |n| (n, c)))
        .map(|(n, c)| at(n, c))
        .collect();
    let width = ChannelCount::clamped(channels);
    Arc::new(AudioBuf::from_planes(
        RATE,
        Planes::new(&samples, width).unwrap(),
    ))
}

pub(crate) fn ramps(frames: usize, channels: usize) -> Arc<AudioBuf<f32>> {
    audio(frames, channels, |n, c| ramp(n, c) as f32)
}

/// The clip of the whole of `audio` from beat `start`.
pub(crate) fn clip<F: Float>(audio: ClipAudio<F>, start: f64) -> ClipValue<F> {
    let layout = SampleLayout::new(audio.frames()).unwrap();
    ClipValue::new(audio, layout, Beat::new(start))
}

/// A clip of a mono ramp of 60 000 frames from beat `start`.
pub(crate) fn ramp_clip(start: f64) -> ClipValue<f32> {
    clip(ClipAudio::Float(ramps(60_000, 1)), start)
}

/// The old and new sides of a jump, `k` frames after it, for a new side that fades in.
pub(crate) fn mix(old: f64, new: f64, k: usize) -> f64 {
    let gain = (k as f64 / 64.0).min(1.0);
    old * (1.0 - gain) + new * gain
}

/// What is left of the old side of a jump `k` frames after it.
pub(crate) fn tail(old: f64, k: usize) -> f64 {
    old * (1.0 - (k as f64 / 64.0).min(1.0))
}

/// Checks each frame of `out` against `expected`, which takes the frame.
#[track_caller]
pub(crate) fn check(out: &[f64], frames: std::ops::Range<usize>, expected: impl Fn(usize) -> f64) {
    for n in frames {
        let want = expected(n);
        assert!(
            (out[n] - want).abs() < 2e-6,
            "frame {n}: {} where {want} is expected",
            out[n]
        );
    }
}

/// A tempo of `bpm` throughout, at once: the position stays.
pub(crate) fn tempo(bpm: f64) -> Command {
    Command::Tempo {
        map: TempoMap::constant(Bpm::new(bpm).unwrap()),
        at: At::NextBlock,
    }
}

/// The loop from the first beat to the second, or none, at once.
pub(crate) fn loop_of(region: Option<(f64, f64)>) -> Command {
    Command::Loop {
        region: region.map(|(from, to)| LoopRegion::new(Beat::new(from), Beat::new(to)).unwrap()),
        at: At::NextBlock,
    }
}

/// A seek to `beat`, at once.
pub(crate) fn seek(beat: f64) -> Command {
    Command::Seek {
        to: Beat::new(beat),
        at: At::NextBlock,
    }
}

/// Gives `machine` `command` at `now`, and publishes through `transport` what that changes and
/// what is then due.
pub(crate) fn give(
    machine: &mut Machine,
    transport: &Publisher<Transport>,
    command: Command,
    now: Frame,
) {
    if let Some(queued) = machine.command(command, now).expect("a command").transport {
        transport.publish(queued.clone());
    }
    apply_due(machine, transport, now);
}

/// Applies what is due by frame `end`, on the frame it is due, and publishes it.
pub(crate) fn apply_due(machine: &mut Machine, transport: &Publisher<Transport>, end: Frame) {
    // Each turn applies a command, of which there are so many at the most.
    for _ in 0..Machine::CAPACITY {
        let Some(due) = machine.deadline().filter(|due| *due <= end) else {
            return;
        };
        if let Some(applied) = machine.advance(due) {
            transport.publish(applied.clone());
        }
    }
}

/// Rolls from `beat`: a seek of a transport that rolls, and a play from there of one that is
/// stopped.
pub(crate) fn roll_at(
    machine: &mut Machine,
    transport: &Publisher<Transport>,
    beat: f64,
    now: Frame,
) {
    match machine.transport().playback() {
        Playback::Playing { .. } => give(machine, transport, seek(beat), now),
        Playback::Stopped { beat: on } => {
            if on != Beat::new(beat) {
                give(machine, transport, seek(beat), now);
            }
            give(machine, transport, Command::Play { at: At::NextBlock }, now);
        }
    }
}

/// Stops on `beat`.
pub(crate) fn stop_on(
    machine: &mut Machine,
    transport: &Publisher<Transport>,
    beat: f64,
    now: Frame,
) {
    let stop = Command::Stop {
        at: At::NextBlock,
        mode: StopMode::Pause,
    };
    give(machine, transport, stop, now);
    give(machine, transport, seek(beat), now);
}

pub(crate) struct Rig<F: Float, H = ClipHandle<F>> {
    pub(crate) node: NodeRig<F>,
    pub(crate) port: AudioOutput,
    pub(crate) handle: H,
    pub(crate) transport: Publisher<Transport>,
    /// What moves the transport, as an app does: by commands.
    pub(crate) machine: Machine,
    /// The output frames rendered, one vector a channel.
    pub(crate) out: Vec<Vec<f64>>,
    /// The output frames the graph has skipped, less those it has repeated.
    skipped: i64,
    /// The output frame after the last block's.
    next: Option<Frame>,
}

impl<F: Float + SamplePoint<F>> Rig<F> {
    pub(crate) fn new(channels: ChannelMap, at: Transport) -> Self {
        let config = RenderConfig::default();
        let transport = Publisher::new(at);
        let (mut node, handle) = Clip::<F>::new(&config, channels, &transport);
        Self::over(&mut node, handle, transport)
    }

    /// A mono rig playing `value` under `at`.
    pub(crate) fn mono(at: Transport, value: ClipValue<F>) -> Self {
        let mut rig = Self::new(ChannelMap::MONO, at);
        rig.handle.set(value).unwrap();
        rig
    }
}

impl<F: Float, H> Rig<F, H> {
    pub(crate) fn over(
        node: &mut impl Node<F>,
        handle: H,
        transport: Publisher<Transport>,
    ) -> Self {
        let node = NodeRig::prepare(node, RenderConfig::default()).unwrap();
        let [port] = node.declaration().audio_outputs().indices().unwrap();
        let machine = Machine::new((*transport.current()).clone());
        Self {
            node,
            port,
            handle,
            machine,
            transport,
            out: vec![Vec::new()],
            skipped: 0,
            next: None,
        }
    }

    pub(crate) fn frame(&self) -> usize {
        self.out[0].len()
    }

    /// The output frame of the next block.
    pub(crate) fn output_frame(&self) -> usize {
        (self.frame() as i64 + self.skipped) as usize
    }

    /// Moves the output frames on by `frames`, or back, as a change of the graph's latency does.
    pub(crate) fn skip(&mut self, frames: i64) {
        self.skipped += frames;
    }

    /// The next block, of `frames` frames. It is cut on the frame of a queued command, which the
    /// machine is advanced on: that is where a command takes effect.
    pub(crate) fn block(&mut self, frames: usize) {
        let mut rest = frames;
        while rest > 0 {
            let at = Frame::new(self.output_frame() as u64);
            apply_due(&mut self.machine, &self.transport, at);
            let cut = self
                .machine
                .deadline()
                .and_then(|due| usize::try_from(due.get().checked_sub(at.get())?).ok())
                .filter(|&ahead| ahead > 0)
                .map_or(rest, |ahead| ahead.min(rest));
            self.render(at, cut);
            rest -= cut;
        }
    }

    /// Blocks of `frames` frames, up to frame `to` or a block past it, over what is published
    /// already: a queued command takes effect inside a block, and nothing is said of it.
    pub(crate) fn uncut_to(&mut self, to: usize, frames: usize) {
        while self.frame() < to {
            self.render(Frame::new(self.output_frame() as u64), frames);
        }
    }

    fn render(&mut self, at: Frame, frames: usize) {
        let follows = self.next;
        self.next = Some(at + Samples::new(frames));
        let output = OutputFrame::new(at, Alignment::ZERO, Arrival::ZERO).following(follows);
        let node = &mut self.node;
        assert_no_alloc(|| node.run(Samples::new(frames), output)).unwrap();
        let planes = self.node.audio_output(self.port);
        // The first block gives the width.
        self.out.resize(planes.channels().count(), Vec::new());
        for (c, out) in self.out.iter_mut().enumerate() {
            out.extend(planes.plane(c).iter().map(|x| x.convert_to::<f64>()));
        }
    }

    /// Blocks of 64 frames, the last shorter, up to frame `to`.
    pub(crate) fn to(&mut self, to: usize) {
        while self.frame() < to {
            self.block(64.min(to - self.frame()));
        }
    }

    /// Another transport altogether, as a test builds one. One that only moves this one is a
    /// [`command`](Self::command): a transport built anew starts another roll, which no seek of a
    /// [`Machine`] does.
    pub(crate) fn publish(&mut self, transport: Transport) {
        self.machine = Machine::new(transport.clone());
        self.transport.publish(transport);
    }

    /// Gives the machine `command` before the next block. One due at once applies on its first
    /// frame, and one queued for later when its block is rendered.
    pub(crate) fn command(&mut self, command: Command) {
        let now = Frame::new(self.output_frame() as u64);
        give(&mut self.machine, &self.transport, command, now);
    }

    /// Moves the position to `beat`, playing on if playing.
    pub(crate) fn seek(&mut self, beat: f64) {
        self.command(seek(beat));
    }

    pub(crate) fn play(&mut self) {
        self.command(Command::Play { at: At::NextBlock });
    }

    /// Rolls from `beat`: a seek of a transport that rolls, and a play from there of one that
    /// is stopped.
    pub(crate) fn roll_at(&mut self, beat: f64) {
        let now = Frame::new(self.output_frame() as u64);
        roll_at(&mut self.machine, &self.transport, beat, now);
    }

    /// Stops on `beat`.
    pub(crate) fn stop_on(&mut self, beat: f64) {
        let now = Frame::new(self.output_frame() as u64);
        stop_on(&mut self.machine, &self.transport, beat, now);
    }

    /// The first channel's output.
    pub(crate) fn mono_out(&self) -> &[f64] {
        &self.out[0]
    }
}
