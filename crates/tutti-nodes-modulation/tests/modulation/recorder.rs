//! The recorder: the points a signal tapped under constructed transports gives.

use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, AudioInput, OutputFrame, RenderConfig};
use tutti_nodes_modulation::tutti_timeline::{
    At, Command, LoopRegion, Machine, Playback, StopMode, Transport,
};
use tutti_nodes_modulation::{AutomationRecorder, Breakpoint, Law};
use tutti_nodes_tap::AudioTap;
use tutti_tempo::TempoMap;
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};

/// The frames of a block, which no period here divides.
const BLOCK: usize = 500;

/// The frames of a beat at 120 BPM and 48 kHz.
const BEAT: f64 = 24_000.0;

fn stopped() -> Transport {
    Transport::new(
        TempoMap::constant(Bpm::new(120.0).unwrap()),
        Default::default(),
        SampleRate::HZ_48000,
        Samples::new(512),
    )
}

/// Playing from beat `from` on the frame `since`.
fn playing(since: u64, from: f64) -> Transport {
    stopped()
        .with_playback(Playback::Playing {
            since: Frame::new(since),
            from: Beat::new(from),
        })
        .unwrap()
}

/// A tap being fed a signal whose value is its output frame.
struct Feed {
    rig: NodeRig<f64>,
    port: AudioInput,
    next: u64,
}

impl Feed {
    fn new(mut tap: AudioTap<f64>) -> Self {
        let rig = NodeRig::prepare(&mut tap, RenderConfig::default()).unwrap();
        let port = rig.declaration().audio_inputs().iter().next().unwrap().0;
        Self { rig, port, next: 0 }
    }

    /// One block, of `signal` at each output frame.
    fn block(&mut self, signal: impl Fn(u64) -> f64) {
        let start = self.next;
        for (i, sample) in self
            .rig
            .audio_input_mut(self.port)
            .plane_mut(0)
            .iter_mut()
            .enumerate()
            .take(BLOCK)
        {
            *sample = signal(start + i as u64);
        }
        let output = OutputFrame::new(
            Frame::new(start),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        self.rig.run(Samples::new(BLOCK), output).unwrap();
        self.next += BLOCK as u64;
    }
}

fn recorder(capacity: usize, every: usize) -> (Feed, AutomationRecorder<f64>) {
    let (tap, recorder) = AutomationRecorder::new(Samples::new(capacity), Samples::new(every));
    (Feed::new(tap), recorder)
}

/// The point of the frame-valued signal at `frame`, at `beat`.
fn point(frame: u64, beat: f64) -> Breakpoint {
    Breakpoint {
        at: Beat::new(beat),
        value: frame as f64,
        to_next: Law::Linear,
    }
}

/// A point a period, the same whether the ring is drained after every block or once, and whether
/// a period falls inside a block or across two.
#[test]
fn a_point_is_taken_every_period_while_the_transport_plays() {
    let want: Vec<Breakpoint> = (0..12_u64)
        .map(|n| point(n * 256, 1.0 + (n * 256) as f64 / BEAT))
        .collect();
    for drain_each in [true, false] {
        let (mut feed, mut recorder) = recorder(8192, 256);
        let song = playing(0, 1.0);
        let mut points = Vec::new();
        for _ in 0..6 {
            feed.block(|frame| frame as f64);
            if drain_each {
                recorder.drain(&song, &mut points);
            }
        }
        recorder.drain(&song, &mut points);
        assert_eq!(points, want, "draining each block: {drain_each}");
    }
}

#[test]
fn a_period_of_no_frames_is_one_frame() {
    let (mut feed, mut recorder) = recorder(8192, 0);
    feed.block(|frame| frame as f64);
    let mut points = Vec::new();
    recorder.drain(&playing(0, 0.0), &mut points);
    assert_eq!(points.len(), BLOCK);
    assert_eq!(points[1], point(1, 1.0 / BEAT));
}

#[test]
fn a_stopped_transport_takes_no_point_and_empties_the_ring() {
    // Two blocks come in between two drains, more than one read of the ring takes, so a ring of
    // four fills unless each drain empties it.
    let (mut feed, mut recorder) = recorder(4 * BLOCK, BLOCK);
    let mut points = Vec::new();
    for _ in 0..5 {
        feed.block(|frame| frame as f64);
        feed.block(|frame| frame as f64);
        recorder.drain(&stopped(), &mut points);
    }
    assert_eq!(points, []);
    assert_eq!(recorder.losses(), Samples::ZERO);
    feed.block(|frame| frame as f64);
    recorder.drain(&playing(5000, 0.0), &mut points);
    assert_eq!(points, [point(5000, 0.0)]);
}

#[test]
fn frames_before_the_frame_playback_counts_from_take_no_point() {
    let (mut feed, mut recorder) = recorder(8192, 250);
    feed.block(|frame| frame as f64);
    feed.block(|frame| frame as f64);
    let mut points = Vec::new();
    recorder.drain(&playing(600, 2.0), &mut points);
    assert_eq!(points, [point(750, 2.0 + 150.0 / BEAT)]);
}

#[test]
fn the_beats_go_round_the_loop() {
    let region = LoopRegion::new(Beat::new(0.0), Beat::new(0.25)).unwrap();
    let song = playing(0, 0.0).with_loop(Some(region)).unwrap();
    let (mut feed, mut recorder) = recorder(16_384, 4000);
    let mut points = Vec::new();
    for _ in 0..17 {
        feed.block(|frame| frame as f64);
    }
    recorder.drain(&song, &mut points);
    let beats: Vec<f64> = points.iter().map(|p| p.at.get()).collect();
    assert_eq!(beats, [0.0, 4000.0 / BEAT, 2000.0 / BEAT]);
}

#[test]
fn a_sample_that_is_not_finite_takes_no_point() {
    let (mut feed, mut recorder) = recorder(8192, 100);
    feed.block(|frame| match frame {
        100 => f64::NAN,
        200 => f64::INFINITY,
        _ => frame as f64,
    });
    let mut points = Vec::new();
    recorder.drain(&playing(0, 0.0), &mut points);
    let values: Vec<f64> = points.iter().map(|p| p.value).collect();
    assert_eq!(values, [0.0, 300.0, 400.0]);
}

#[test]
fn the_frames_a_full_ring_refuses_are_counted() {
    let (mut feed, mut recorder) = recorder(BLOCK, 100);
    feed.block(|frame| frame as f64);
    feed.block(|frame| frame as f64);
    assert_eq!(recorder.losses(), Samples::new(BLOCK));
    let mut points = Vec::new();
    recorder.drain(&playing(0, 0.0), &mut points);
    assert_eq!(points.len(), 5);
}

/// The frames under a queued stop give no point, and those under the start and the seek after it give
/// the beats of theirs.
#[test]
fn queued_changes_are_taken_on_their_frames() {
    let mut machine = Machine::new(playing(0, 0.0));
    let at = |frame| At::Frame(Frame::new(frame));
    for command in [
        Command::Stop {
            mode: StopMode::Pause,
            at: at(250),
        },
        Command::Play { at: at(650) },
        Command::Seek {
            to: Beat::new(4.0),
            at: at(800),
        },
    ] {
        machine.command(command, Frame::ZERO).unwrap();
    }
    let (tap, mut recorder) = AutomationRecorder::<f64>::new(Samples::new(4096), Samples::new(100));
    let mut feed = Feed::new(tap);
    feed.block(|frame| frame as f64);
    feed.block(|frame| frame as f64);
    let mut points = Vec::new();
    recorder.drain(machine.transport(), &mut points);
    let beats = [0.0, 100.0, 200.0, 300.0]; // The song stands from frame 250 to 650.
    let want = [
        (0.0, beats[0]),
        (100.0, beats[1]),
        (200.0, beats[2]),
        (700.0, beats[3]),
        (800.0, 4.0 * BEAT),
        (900.0, 4.0 * BEAT + 100.0),
    ];
    assert_eq!(points.len(), want.len(), "{points:?}");
    for (point, (value, beat)) in points.iter().zip(want) {
        assert_eq!(point.value, value);
        assert!((point.at.get() - beat / BEAT).abs() < 1e-9, "{point:?}");
    }
}
