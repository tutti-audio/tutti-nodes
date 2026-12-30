//! Which input frame an inlet says it played at which output frame, against the input's own
//! frame numbers.
//!
//! The input is a quadrature pair, `sin` and `cos` of one turn every [`PERIOD`] frames of the
//! frame's number: the angle of an output frame's two channels is the input position it was read
//! at, whatever the resampler's gain.

use crate::support::{RATE, Rig, config};
use std::f64::consts::TAU;
use tutti_buffers::{ChannelMap, Float, Interleaved};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame};
use tutti_nodes_inlet::{
    ClockRatio, FollowReadings, FollowingInlet, Inlet, InletPosition, InletPositions, InletWriter,
    LoopBandwidth,
};
use tutti_units::{Frame, SampleSpan, Samples};

const PERIOD: f64 = 4096.0;
const BLOCK: usize = 64;
const TARGET: usize = 512;
const CAPACITY: usize = 8192;

/// Writes the input frames `from..from + frames`.
fn push<F: Float>(writer: &mut InletWriter<F>, from: u64, frames: usize) {
    let samples: Vec<F> = (from..from + frames as u64)
        .flat_map(|n| {
            let (sin, cos) = (TAU * n as f64 / PERIOD).sin_cos();
            [F::from_f32(sin as f32), F::from_f32(cos as f32)]
        })
        .collect();
    writer
        .push(Interleaved::new(&samples, ChannelMap::STEREO.channels()).unwrap())
        .expect("the ring has room");
}

/// How far, in frames, output frame `offset` of `block` is from the input position `want`, by its
/// angle.
fn off<F: Float>(block: &[Vec<F>], offset: usize, want: f64) -> f64 {
    let angle = f64::from(block[0][offset].to_f32()).atan2(f64::from(block[1][offset].to_f32()));
    let got = angle / TAU * PERIOD;
    (got - want + PERIOD / 2.0).rem_euclid(PERIOD) - PERIOD / 2.0
}

/// A following inlet of a stereo ring, its producer, and the frame of the next block.
struct Following<F: Float + rubato::Sample> {
    rig: Rig<F>,
    writer: InletWriter<F>,
    readings: FollowReadings,
    positions: InletPositions,
    written: u64,
    frame: u64,
}

impl<F: Float + rubato::Sample> Following<F> {
    fn new(bandwidth: LoopBandwidth) -> Self {
        let (node, writer, readings) = FollowingInlet::<F>::new(
            ChannelMap::STEREO,
            Samples::new(CAPACITY),
            RATE,
            Samples::new(TARGET),
        );
        Self {
            rig: Rig::new(&mut node.with_bandwidth(bandwidth), BLOCK),
            positions: writer.positions(),
            writer,
            readings,
            written: 0,
            frame: 0,
        }
    }

    fn push(&mut self, frames: usize) {
        push(&mut self.writer, self.written, frames);
        self.written += frames as u64;
    }

    /// One block; the output and the first frame of the block.
    fn block(&mut self) -> (Vec<Vec<F>>, u64) {
        let start = self.frame;
        self.frame += BLOCK as u64;
        (self.rig.block(BLOCK), start)
    }

    /// Renders one block and checks the pair it left: its frame in the output, and one as far into
    /// the block as it goes, carried there with the ratio. Returns the pair.
    fn check(&mut self) -> InletPosition {
        let (out, start) = self.block();
        let pair = self.positions.latest().expect("a frame has played");
        assert_eq!(Some(pair), self.readings.positions().latest());
        let at = (pair.output.get() - start) as usize;
        let error = off(&out, at, pair.input.get());
        assert!(
            error.abs() < 0.01,
            "at {pair:?} the output is {error} frames off"
        );
        // Within the block the ratio is on its way to the one stated, so carrying is off by at
        // most its change times the distance: under 0.01 frame here.
        let last = pair.input.get() + (BLOCK - 1 - at) as f64 * pair.ratio.get();
        let error = off(&out, BLOCK - 1, last);
        assert!(
            error.abs() < 0.02,
            "carried from {pair:?} to the end: {error} frames off"
        );
        pair
    }
}

/// Nothing is said before a frame has played. The first pair is of the output frame that the
/// start's first input, the frame 3000 - 513 of a push of 3000, comes out at: 31 frames into the
/// first playing block. At equal rates each block after is 64 input frames on.
fn positions_at_equal_rates<F: Float + rubato::Sample>() {
    let mut inlet = Following::<F>::new(LoopBandwidth::DEFAULT);
    inlet.block();
    assert_eq!(inlet.positions.latest(), None, "before anything was pushed");
    inlet.push(3000);
    let first = (3000 - TARGET - 1) as u64;
    let (_, start) = inlet.block();
    let pair = inlet.positions.latest().expect("a frame has played");
    assert_eq!(pair.output, Frame::new(start + 31));
    assert_eq!(pair.input.get(), first as f64);
    assert_eq!(pair.ratio, ClockRatio::UNITY);
    // The window is still on the onset here: the next blocks check the sound.
    for k in 1..50 {
        inlet.push(BLOCK);
        let pair = inlet.check();
        assert_eq!(pair.output, Frame::new(start + k * BLOCK as u64));
        let want = first + k * BLOCK as u64 - 31;
        assert!(
            (pair.input.get() - want as f64).abs() < 1.0,
            "{pair:?} for {want}"
        );
    }
}

#[test]
fn a_position_is_the_accepted_frame_played_at_equal_rates_f32() {
    positions_at_equal_rates::<f32>();
}

#[test]
fn a_position_is_the_accepted_frame_played_at_equal_rates_f64() {
    positions_at_equal_rates::<f64>();
}

/// A producer 300 ppm fast, followed at 1 Hz: with the loop converged the output frame of each
/// pair has the input frame it states, within 0.01 frame, as the ratio dithers about 1.0003.
#[test]
fn a_position_holds_for_a_drifting_producer() {
    let mut inlet = Following::<f64>::new(LoopBandwidth::MAX);
    let mut ratios = 0.0;
    for k in 0..4000u64 {
        // The producer's frames up to the end of the block, then the block.
        let due = TARGET as u64 + 1 + (k as f64 * BLOCK as f64 * 1.0003) as u64;
        inlet.push((due - inlet.written) as usize);
        if k > 2000 {
            ratios += inlet.check().ratio.get();
        } else {
            inlet.block();
        }
    }
    let mean = ratios / 1999.0;
    assert!((mean - 1.0003).abs() < 2e-5, "the mean ratio is {mean}");
}

/// Running the ring dry leaves the last pair until a new start plays; the new pair counts every
/// accepted frame, the ones the start drops too.
#[test]
fn a_position_is_right_again_after_running_dry() {
    let mut inlet = Following::<f64>::new(LoopBandwidth::DEFAULT);
    inlet.push(TARGET + 1);
    for _ in 0..11 {
        inlet.block();
    }
    let before = inlet.positions.latest().expect("frames played");
    // The queue ran out inside a block, whose silence is no input frame.
    let end = before.end_input.expect("the queue ran out").get();
    assert_eq!(end, (TARGET + 1) as f64);
    inlet.block();
    assert_eq!(
        inlet.positions.latest(),
        Some(before),
        "silence says nothing new"
    );
    inlet.push(2000);
    let first = inlet.written - TARGET as u64 - 1;
    let (_, start) = inlet.block();
    let pair = inlet.positions.latest().unwrap();
    assert_eq!(
        pair.output,
        Frame::new(start + 31 + u64::from(pair.ratio < ClockRatio::UNITY))
    );
    assert!(
        (pair.input.get() - first as f64).abs() < 1.0,
        "{pair:?} for {first}"
    );
    for _ in 0..6 {
        inlet.push(BLOCK);
        inlet.check();
    }
}

/// The plain inlet says which accepted frame each block began with, a whole number at a ratio of 1,
/// through a gap: frame 100 plays first after the ring ran dry at 100.
fn plain_positions<F: Float>() {
    let (mut node, mut writer) = Inlet::<F>::new(ChannelMap::STEREO, Samples::new(CAPACITY), RATE);
    let positions = writer.positions();
    let mut rig = Rig::<F>::new(&mut node, BLOCK);
    rig.block(BLOCK);
    assert_eq!(positions.latest(), None);
    let check = |rig: &mut Rig<F>, frame: u64, input: u64| {
        let out = rig.block(BLOCK);
        let pair = positions.latest().unwrap();
        assert_eq!(pair.output, Frame::new(frame));
        assert_eq!(pair.input.get(), input as f64);
        assert_eq!(pair.ratio, ClockRatio::UNITY);
        assert!(off(&out, 0, input as f64).abs() < 0.01);
    };
    push(&mut writer, 0, 100);
    check(&mut rig, 64, 0);
    check(&mut rig, 128, 64);
    rig.block(BLOCK);
    assert_eq!(positions.latest().unwrap().output, Frame::new(128));
    push(&mut writer, 100, 64);
    check(&mut rig, 256, 100);
}

#[test]
fn the_plain_inlets_position_is_a_whole_frame_f32() {
    plain_positions::<f32>();
}

#[test]
fn the_plain_inlets_position_is_a_whole_frame_f64() {
    plain_positions::<f64>();
}

/// The frame of a pair is the graph's output frame the block's first sample comes out at, as
/// `Io::output_frame` gives it to a tap: 1000 frames into a graph aligned 100 frames late.
#[test]
fn a_position_counts_in_the_frames_of_the_graphs_outputs() {
    let (mut node, mut writer) =
        Inlet::<f32>::new(ChannelMap::STEREO, Samples::new(CAPACITY), RATE);
    let positions = writer.positions();
    push(&mut writer, 0, BLOCK);
    let mut rig = NodeRig::<f32>::prepare(&mut node, config(BLOCK)).expect("the node prepares");
    let output = OutputFrame::new(
        Frame::new(1000),
        Alignment::new(Samples::new(100)),
        Arrival::new(Samples::ZERO),
    );
    tutti_nodes_contract::allocates_nothing(|| {
        rig.run(Samples::new(BLOCK), output).expect("the rig runs");
    });
    assert_eq!(positions.latest().unwrap().output, output.frame());
    assert_eq!(output.frame(), Frame::new(1100));
}

/// Preparing the node again keeps the count: the accepted frames are numbered from the first one,
/// whatever processor plays them.
#[test]
fn a_position_goes_on_counting_when_the_node_is_prepared_again() {
    let (mut node, mut writer) =
        Inlet::<f64>::new(ChannelMap::STEREO, Samples::new(CAPACITY), RATE);
    let positions = writer.positions();
    push(&mut writer, 0, BLOCK);
    Rig::new(&mut node, BLOCK).block(BLOCK);
    push(&mut writer, BLOCK as u64, BLOCK);
    let out = Rig::new(&mut node, BLOCK).block(BLOCK);
    let pair = positions.latest().unwrap();
    assert_eq!(pair.input.get(), BLOCK as f64);
    assert!(off(&out, 0, pair.input.get()).abs() < 0.01);
}

fn output_at(positions: &InletPositions, input: f64) -> Option<u64> {
    let position = positions.latest().expect("a frame has played");
    position
        .output_at(SampleSpan::clamped(input))
        .map(Frame::get)
}

/// 100 frames play from output frame 64, and the next 128 from 256, after a gap.
#[test]
fn the_plain_inlet_finds_no_frame_across_a_gap() {
    let (mut node, mut writer) =
        Inlet::<f32>::new(ChannelMap::STEREO, Samples::new(CAPACITY), RATE);
    let positions = writer.positions();
    let mut rig = Rig::<f32>::new(&mut node, BLOCK);
    rig.block(BLOCK);
    push(&mut writer, 0, 100);
    rig.block(BLOCK);
    assert_eq!(output_at(&positions, 0.0), Some(64));
    // Still in the queue, or not written yet: a guess.
    assert_eq!(output_at(&positions, 99.0), Some(163));
    assert_eq!(output_at(&positions, 200.0), Some(264));

    rig.block(BLOCK);
    assert_eq!(output_at(&positions, 99.0), Some(163));
    assert_eq!(output_at(&positions, 100.0), None, "the queue ran out");
    push(&mut writer, 100, 128);
    assert_eq!(output_at(&positions, 100.0), None, "it has not played yet");

    rig.block(BLOCK);
    rig.block(BLOCK);
    assert_eq!(output_at(&positions, 99.0), None, "from before the gap");
    assert_eq!(output_at(&positions, 100.0), Some(192));
    assert_eq!(output_at(&positions, 227.0), Some(319));
}

/// The queue can run out exactly at the end of a block, which only the next one notices.
#[test]
fn the_plain_inlet_notices_a_gap_between_two_blocks() {
    let (mut node, mut writer) =
        Inlet::<f32>::new(ChannelMap::STEREO, Samples::new(CAPACITY), RATE);
    let positions = writer.positions();
    let mut rig = Rig::<f32>::new(&mut node, BLOCK);
    push(&mut writer, 0, BLOCK);
    rig.block(BLOCK);
    assert_eq!(positions.latest().unwrap().end_input, None);
    rig.block(BLOCK);
    let end = SampleSpan::clamped(BLOCK as f64);
    assert_eq!(positions.latest().unwrap().end_input, Some(end));
}

/// Played from output frame 0 on, half a frame and more before input 100.
#[test]
fn a_position_is_carried_to_the_nearest_frame_of_the_graph() {
    let position = InletPosition {
        output: Frame::new(10),
        input: SampleSpan::clamped(100.0),
        ratio: ClockRatio::clamped(1.001),
        first_input: SampleSpan::clamped(0.0),
        end_input: None,
    };
    let output_at = |input| position.output_at(SampleSpan::clamped(input));
    assert_eq!(output_at(100.6), Some(Frame::new(11)));
    assert_eq!(output_at(2102.0), Some(Frame::new(2010)));
    assert_eq!(output_at(90.0), Some(Frame::new(0)));
    assert_eq!(output_at(80.0), None, "before frame 0");
}

/// The start skips what is older than the target, and the end is the last frame that is heard:
/// what the resampler still holds then is not played.
#[test]
fn the_following_inlet_finds_only_frames_that_it_played() {
    let mut inlet = Following::<f64>::new(LoopBandwidth::DEFAULT);
    inlet.push(3000);
    let first = (3000 - TARGET - 1) as f64;
    inlet.block();
    let start = inlet.positions.latest().unwrap();
    assert_eq!(start.first_input.get(), first);
    assert_eq!(output_at(&inlet.positions, first - 1.0), None, "skipped");
    assert_eq!(output_at(&inlet.positions, first), Some(31));

    inlet.push(60);
    let mut last_block = inlet.block();
    for _ in 0..TARGET / BLOCK + 2 {
        if inlet.positions.latest().unwrap().end_input.is_none() {
            last_block = inlet.block();
        }
    }
    // The queue gave its 3,060 frames, and the resampler keeps about 28 of them.
    let end = inlet.positions.latest().unwrap().end_input.unwrap().get();
    assert!((end - 3032.0).abs() <= 1.0, "it ends at {end}");
    assert_eq!(output_at(&inlet.positions, end), None);
    let (block, block_start) = last_block;
    let last = output_at(&inlet.positions, end - 1.0).unwrap();
    assert_eq!(last, block_start + BLOCK as u64 - 1);
    // Away from the end, where the resampler reads into the silence, the sound is there.
    let input = end - 41.0;
    let offset = (output_at(&inlet.positions, input).unwrap() - block_start) as usize;
    assert!(off(&block, offset, input).abs() < 1.0);

    inlet.push(2000);
    assert_eq!(output_at(&inlet.positions, 4_600.0), None, "not played yet");
    inlet.block();
    assert_eq!(output_at(&inlet.positions, end - 1.0), None);
    assert!(output_at(&inlet.positions, 4_600.0).is_some());
}

/// Without a processor the graph can render any number of frames.
#[test]
fn a_node_that_is_prepared_again_finds_no_frame_from_before() {
    let (mut node, mut writer) =
        Inlet::<f64>::new(ChannelMap::STEREO, Samples::new(CAPACITY), RATE);
    let positions = writer.positions();
    push(&mut writer, 0, 2 * BLOCK);
    let mut rig = Rig::new(&mut node, BLOCK);
    rig.block(BLOCK);
    assert_eq!(output_at(&positions, 64.0), Some(64));
    drop(rig);
    assert_eq!(output_at(&positions, 64.0), None);
    let mut rig = Rig::new(&mut node, BLOCK);
    assert_eq!(output_at(&positions, 64.0), None);
    rig.block(BLOCK);
    assert_eq!(output_at(&positions, 63.0), None);
    assert!(output_at(&positions, 64.0).is_some());
}

#[test]
fn a_following_inlet_that_is_prepared_again_finds_no_frame_from_before() {
    let (mut node, mut writer, _readings) = FollowingInlet::<f64>::new(
        ChannelMap::STEREO,
        Samples::new(CAPACITY),
        RATE,
        Samples::new(TARGET),
    );
    let positions = writer.positions();
    push(&mut writer, 0, TARGET + 1);
    let mut rig = Rig::new(&mut node, BLOCK);
    rig.block(BLOCK);
    assert_eq!(output_at(&positions, 10.0), Some(41));
    // The resampler has taken this one, and it plays in the next block.
    assert_eq!(output_at(&positions, 40.0), Some(71));
    drop(rig);
    let check = || {
        assert_eq!(output_at(&positions, 32.0), Some(63), "the last one played");
        assert_eq!(output_at(&positions, 40.0), None);
    };
    check();
    let rig = Rig::new(&mut node, BLOCK);
    check();
    drop(rig);
    check();
}
