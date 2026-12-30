//! The automation node: each frame's value under constructed transports against the figures of the
//! curve's laws, a published curve, idle, and the checks every node passes.

use arc_lend::Publisher;
use tutti_buffers::Float;
use tutti_graph_contract::{
    Instance, Shape, f32_agrees_with_f64, output_does_not_depend_on_the_cut,
    process_does_not_allocate, writes_every_output_sample,
};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_nodes_contract::assert_near;
use tutti_nodes_modulation::tutti_timeline::{LoopRegion, Playback, Transport};
use tutti_nodes_modulation::{Automation, Breakpoint, BreakpointCurve, Curvature, Law};
use tutti_tempo::{TempoMap, TempoPoint};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};

/// The frames of a block of the renders here.
const BLOCK: usize = 500;

/// The frames of a beat at 120 BPM and 48 kHz.
const BEAT: u64 = 24_000;

const SHAPE: Shape = Shape::new(0, 0);

fn bpm(tempo: f64) -> Bpm {
    Bpm::new(tempo).unwrap()
}

fn transport(tempo: TempoMap) -> Transport {
    Transport::new(
        tempo,
        Default::default(),
        SampleRate::HZ_48000,
        Samples::new(4096),
    )
}

fn constant() -> Transport {
    transport(TempoMap::constant(bpm(120.0)))
}

fn stopped_at(beat: f64) -> Transport {
    constant()
        .with_playback(Playback::Stopped {
            beat: Beat::new(beat),
        })
        .unwrap()
}

/// `transport`, playing from `beat` on the frame `since`.
fn play(transport: Transport, since: u64, beat: f64) -> Transport {
    transport
        .with_playback(Playback::Playing {
            since: Frame::new(since),
            from: Beat::new(beat),
        })
        .unwrap()
}

fn curve(points: &[(f64, f64, Law)]) -> BreakpointCurve {
    let points: Vec<Breakpoint> = points
        .iter()
        .map(|&(at, value, to_next)| Breakpoint {
            at: Beat::new(at),
            value,
            to_next,
        })
        .collect();
    BreakpointCurve::try_from(points).unwrap()
}

/// A rise from -1 at beat 0 to 3 at beat 4.
fn rise() -> BreakpointCurve {
    curve(&[(0.0, -1.0, Law::Linear), (4.0, 3.0, Law::Linear)])
}

/// The blocks of `node` from frame 0 of the graph's outputs, `before` run before the block at each
/// frame it is given: the samples, and the frames the node was skipped at.
fn render_skipping(
    mut node: Automation<f64>,
    frames: u64,
    mut before: impl FnMut(u64),
) -> (Vec<f64>, Vec<u64>) {
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).unwrap();
    rig.honour_idle(true);
    let out = rig.declaration().audio_outputs().iter().next().unwrap().0;
    let (mut samples, mut skipped) = (Vec::new(), Vec::new());
    for start in (0..frames).step_by(BLOCK) {
        before(start);
        let output = OutputFrame::new(
            Frame::new(start),
            Alignment::new(Samples::ZERO),
            Arrival::new(Samples::ZERO),
        );
        rig.run(Samples::new(BLOCK), output).unwrap();
        if rig.is_skipped() {
            skipped.push(start);
        }
        samples.extend_from_slice(&rig.audio_output(out).plane(0)[..BLOCK]);
    }
    (samples, skipped)
}

fn render(node: Automation<f64>, frames: u64) -> Vec<f64> {
    render_skipping(node, frames, |_| {}).0
}

fn node(transport: Transport, curve: BreakpointCurve) -> Automation<f64> {
    Automation::new(Publisher::new(transport), curve).0
}

/// Under a ramp linear in beats from 90 to 200 BPM over eight beats, the beat `t` seconds in is
/// `90 / k * (e^(k t / 60) - 1)` with `k = 110 / 8`, and each law reads it.
#[test]
fn each_frame_reads_the_curve_at_its_beat_under_a_tempo_ramp() {
    let ramp = TempoMap::new([
        TempoPoint::ramp_beats(Beat::ZERO, bpm(90.0)),
        TempoPoint::step(Beat::new(8.0), bpm(200.0)),
    ])
    .unwrap();
    let k = Curvature::new(2.0).unwrap();
    let points = curve(&[
        (0.0, 0.0, Law::Linear),
        (1.0, 1.0, Law::Smootherstep),
        (2.0, 5.0, Law::Hold),
        (3.0, -2.0, Law::Exp(k)),
        (4.0, 2.0, Law::Linear),
    ]);
    let out = render(node(play(transport(ramp), 0, 0.0), points), 100_000);
    let slope = 110.0 / 8.0;
    for (frame, &got) in out.iter().enumerate() {
        let seconds = frame as f64 / 48_000.0;
        let beat = 90.0 / slope * (slope * seconds / 60.0).exp_m1();
        let t = beat.fract();
        let want = match beat as u64 {
            0 => t,
            1 => 1.0 + 4.0 * t * t * t * (t * (t * 6.0 - 15.0) + 10.0),
            2 => 5.0,
            3 => -2.0 + 4.0 * (2.0 * t).exp_m1() / 2.0_f64.exp_m1(),
            _ => 2.0,
        };
        // A frame within rounding of a point may read either side of its jump.
        if (beat - beat.round()).abs() > 1e-6 {
            assert_near(got, want, 1e-6, &format!("frame {frame}, beat {beat}"));
        }
    }
}

#[test]
fn a_loop_wrap_puts_the_value_back_at_the_loop_starts() {
    let region = LoopRegion::new(Beat::new(1.0), Beat::new(2.0)).unwrap();
    let song = play(constant().with_loop(Some(region)).unwrap(), 0, 0.0);
    let out = render(node(song, rise()), 4 * BEAT);
    // Beat b reads -1 + b. The wrap is on frame 48 000.
    let at = |frame: u64| out[frame as usize];
    assert_near(at(2 * BEAT - 1), 1.0 - 1.0 / BEAT as f64, 1e-9, "before");
    assert_eq!(at(2 * BEAT), 0.0);
    assert_near(at(2 * BEAT + BEAT / 2), 0.5, 1e-9, "after");
    assert_eq!(at(3 * BEAT), 0.0);
}

#[test]
fn a_published_transport_takes_the_value_to_its_position() {
    let transport = Publisher::new(play(constant(), 0, 0.0));
    let (node, _controls) = Automation::new(&transport, rise());
    // At frame 2000 a seek to beat 3, and at 4000 one back to beat 0.5.
    let (out, _) = render_skipping(node, 6000, |start| {
        if start == 2000 {
            transport.publish(play(constant(), 2000, 3.0));
        }
        if start == 4000 {
            transport.publish(play(constant(), 4000, 0.5));
        }
    });
    let per_frame = 1.0 / BEAT as f64;
    assert_near(out[1999], -1.0 + 1999.0 * per_frame, 1e-9, "before");
    assert_near(out[2000], 2.0, 1e-9, "the seek forward");
    assert_near(out[3999], 2.0 + 1999.0 * per_frame, 1e-9, "after it");
    assert_near(out[4000], -0.5, 1e-9, "the seek back");
}

#[test]
fn a_stopped_transport_gives_the_value_at_its_beat_in_every_frame() {
    let out = render(node(stopped_at(1.5), rise()), 3000);
    assert!(out.iter().all(|&v| v == 0.5), "{:?}", &out[..4]);
}

#[test]
fn a_published_curve_is_played_from_the_next_call() {
    let transport = Publisher::new(play(constant(), 0, 0.0));
    let (node, controls) = Automation::new(&transport, rise());
    let (out, _) = render_skipping(node, 4000, |start| {
        if start == 2000 {
            // Fewer points than the one before, so the place in that one is past its end.
            controls.curve.set(curve(&[(0.0, 7.0, Law::Linear)]));
        }
    });
    assert_near(out[1999], -1.0 + 1999.0 / BEAT as f64, 1e-9, "before");
    assert!(out[2000..].iter().all(|&v| v == 7.0));
}

/// 0 up to beat 1, then up to 1 at beat 2.
fn late_rise() -> BreakpointCurve {
    curve(&[(1.0, 0.0, Law::Linear), (2.0, 1.0, Law::Linear)])
}

#[test]
fn a_stopped_node_at_zero_is_skipped_and_a_publication_wakes_it() {
    let transport = Publisher::new(stopped_at(0.5));
    let (node, controls) = Automation::new(&transport, late_rise());
    let (out, skipped) = render_skipping(node, 6000, |start| {
        if start == 1500 {
            controls.curve.set(curve(&[(0.0, 2.0, Law::Linear)]));
        }
        if start == 2500 {
            controls.curve.set(late_rise());
        }
        if start == 3500 {
            transport.publish(stopped_at(1.5));
        }
    });
    // Every block but the first and those a publication woke it in.
    assert_eq!(
        skipped,
        [500, 1_000, 2_000, 3_000, 4_000, 4_500, 5_000, 5_500]
    );
    assert!(out[..1500].iter().all(|v| v.to_bits() == 0));
    assert!(out[1500..2500].iter().all(|&v| v == 2.0));
    assert!(out[2500..3500].iter().all(|v| v.to_bits() == 0));
    assert!(out[3500..].iter().all(|&v| v == 0.5));
}

/// A stopped node at a value other than 0 is skipped with its output at it.
#[test]
fn a_stopped_node_at_a_level_is_skipped_at_it() {
    let (out, skipped) = render_skipping(node(stopped_at(1.5), late_rise()), 3_000, |_| {});
    assert_eq!(skipped, [500, 1_000, 1_500, 2_000, 2_500]);
    assert!(out.iter().all(|&v| v == 0.5), "{:?}", &out[..4]);
}

/// A playing node on a flat stretch, of a level or of zeros that end at beat 1, is not skipped, and
/// the last reaches its rise.
#[test]
fn a_node_with_a_playing_transport_is_never_skipped() {
    for (song, points) in [
        (play(constant(), 0, 0.0), curve(&[(0.0, 1.0, Law::Linear)])),
        (play(constant(), 0, 0.0), late_rise()),
    ] {
        let (_, skipped) = render_skipping(node(song, points), BEAT + 1000, |_| {});
        assert_eq!(skipped, [0u64; 0]);
    }
    let out = render(node(play(constant(), 0, 0.0), late_rise()), BEAT + 1000);
    assert_near(
        out[BEAT as usize + 500],
        500.0 / BEAT as f64,
        1e-9,
        "the rise",
    );
}

#[test]
fn a_negative_zero_is_written_as_the_zero_a_skip_reads() {
    let out = render(
        node(stopped_at(0.0), curve(&[(0.0, -0.0, Law::Linear)])),
        1500,
    );
    assert!(out.iter().all(|v| v.to_bits() == 0));
}

#[test]
fn a_value_past_an_f32_stays_finite_in_an_f32_graph() {
    let mut node = Automation::<f32>::new(
        Publisher::new(stopped_at(0.0)),
        curve(&[(0.0, 1e300, Law::Linear)]),
    )
    .0;
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).unwrap();
    let out = rig.declaration().audio_outputs().iter().next().unwrap().0;
    let output = OutputFrame::new(
        Frame::ZERO,
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    );
    rig.run(Samples::new(BLOCK), output).unwrap();
    assert_eq!(rig.audio_output(out).plane(0)[0], f32::MAX);
}

fn instance<F: Float>() -> Instance<F> {
    let song = play(constant(), 0, 0.0);
    let points = curve(&[
        (0.0, 0.0, Law::Smootherstep),
        (0.01, 1.0, Law::Hold),
        (0.02, -1.0, Law::Linear),
        (0.05, 0.0, Law::Linear),
    ]);
    Instance::new(Automation::<F>::new(Publisher::new(song), points).0)
}

#[test]
fn the_automation_passes_the_checks() {
    let config = RenderConfig::default();
    writes_every_output_sample(instance::<f32>, SHAPE, config).unwrap();
    writes_every_output_sample(instance::<f64>, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(instance::<f32>, SHAPE, config).unwrap();
    output_does_not_depend_on_the_cut(instance::<f64>, SHAPE, config).unwrap();
    process_does_not_allocate(instance::<f32>, SHAPE, config).unwrap();
    process_does_not_allocate(instance::<f64>, SHAPE, config).unwrap();
    f32_agrees_with_f64(instance::<f32>, instance::<f64>, SHAPE, config, None, 1e-6).unwrap();
}

#[test]
fn a_curve_is_pending_until_a_block_has_read_it() {
    let (mut node, controls) = Automation::<f64>::new(
        Publisher::new(stopped_at(0.0)),
        curve(&[(0.0, 1.0, Law::Linear)]),
    );
    let before = controls.curve.set(curve(&[(0.0, 2.0, Law::Linear)]));
    let mut rig = NodeRig::prepare(&mut node, RenderConfig::default()).unwrap();
    // `prepare` looks at the curve for the value it starts from.
    assert!(!controls.curve.running().generation.has_reached(before));
    let mut block = |number: u64| {
        let at = OutputFrame::new(Frame::new(64 * number), Alignment::ZERO, Arrival::ZERO);
        tutti_nodes_contract::allocates_nothing(|| rig.run(Samples::new(64), at)).unwrap();
    };
    block(0);
    assert!(controls.curve.running().generation.has_reached(before));
    let after = controls.curve.set(curve(&[(0.0, 3.0, Law::Linear)]));
    assert!(!controls.curve.running().generation.has_reached(after));
    block(1);
    assert!(controls.curve.running().generation.has_reached(after));
}
