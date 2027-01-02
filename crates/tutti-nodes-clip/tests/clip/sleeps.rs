//! A clip that is silent while the transport rolls sleeps until it may sound: what it renders
//! has the bits of a node that is called in every block.

use crate::clip_test_setup::{
    BEAT, ClipTestSetup, clip, looped, mix, playing, ramp, ramp_clip, ramps,
};
use crate::drive::{ClipValue, Lost};
use crate::streamed::{Rendering, capacity, load, streaming_with};
use tutti_buffers::ChannelMap;
use tutti_dsp_sample::SampleLayout;
use tutti_graph_node::{Alignment, Arrival, OutputFrame};
use tutti_nodes_clip::tutti_stream::MemorySource;
use tutti_nodes_clip::{ClipAudio, ClipMap};
use tutti_timeline::{SecondsPerSecond, Segment, TimeMap, Transport};
use tutti_units::{Beat, BeatDuration, Frame, Samples, Seconds};

/// Renders `value` under `transport` up to frame `to` in blocks of `block` frames, and returns the
/// output's bits and how many blocks skipped the node.
fn render(
    transport: Transport,
    value: ClipValue,
    block: usize,
    to: usize,
    sleeps: bool,
) -> (Vec<u64>, usize) {
    let mut setup = ClipTestSetup::mono(transport, value);
    setup.node.honour_idle(sleeps);
    let mut skipped = 0;
    while setup.frame() < to {
        setup.block(block);
        skipped += usize::from(setup.node.is_skipped());
    }
    (
        setup.mono_out().iter().map(|x| x.to_bits()).collect(),
        skipped,
    )
}

/// Renders both ways, checks the bits are one and that the clip sounds, and returns the output
/// and the share of blocks skipped.
#[track_caller]
fn same(
    transport: fn() -> Transport,
    value: fn() -> ClipValue,
    block: usize,
    to: usize,
) -> (Vec<u64>, f64) {
    let (asleep, skipped) = render(transport(), value(), block, to, true);
    let (awake, _) = render(transport(), value(), block, to, false);
    let differs = asleep.iter().zip(&awake).position(|(a, b)| a != b);
    assert_eq!(differs, None, "blocks of {block}");
    assert!(asleep.iter().any(|&bits| bits != 0), "it sounds");
    let blocks = asleep.len() / block;
    (asleep, skipped as f64 / blocks as f64)
}

#[test]
fn asleep_before_its_start_and_after_its_end_it_renders_what_a_called_node_does() {
    for block in [1, 64, 512] {
        // Beat 1 to the ramp's end at frame 84 000.
        let (out, skipped) = same(|| playing(0, 0.0), || ramp_clip(1.0), block, 120_000);
        assert_eq!(out[BEAT + 100], ramp(100, 0).to_bits());
        // Silent for half of the run, less what it composes ahead and a block at each end.
        assert!(skipped > 0.45, "{skipped} in blocks of {block}");
    }
}

/// Under a time map the audio runs out on the map's last segment, and the node sleeps from there;
/// an earlier segment that has run past the audio is followed by one that reads it again, so the
/// node is not to sleep there.
#[test]
fn a_mapped_clip_sleeps_once_its_last_segment_has_run_out_and_not_before() {
    let turning = || {
        let segment = |start: f64, source: f64| Segment::<Seconds> {
            start: Seconds::new(start),
            source: Seconds::new(source),
            slope: SecondsPerSecond::new(1.0).unwrap(),
        };
        // A quarter of a second of audio: the first second runs past it, and the second reads it
        // from the top.
        let map = TimeMap::<Seconds>::new([segment(0.0, 0.0), segment(1.0, 0.0)]).unwrap();
        clip(ClipAudio::Float(ramps(12_000, 1)), 0.0)
            .with_map(ClipMap::Seconds(std::sync::Arc::new(map)))
    };
    for block in [1, 64, 512] {
        let (out, skipped) = same(|| playing(0, 0.0), turning, block, 200_000);
        assert_eq!(out[48_000 + 100], ramp(100, 0).to_bits());
        assert!(skipped > 0.6, "{skipped} in blocks of {block}");
    }
}

/// Under a transport loop: the next lap's start, and a lap whose wrap lands inside the clip's
/// window, past its start.
#[test]
fn a_loop_that_brings_the_clip_round_again_wakes_it() {
    for block in [1, 64, 512] {
        // Beats 1 to 2 of a loop over 0 to 2: silent for the first beat of every lap.
        let next_lap = || clip(ClipAudio::Float(ramps(BEAT, 1)), 1.0);
        let (out, skipped) = same(
            || looped(playing(0, 0.0), 0.0, 2.0),
            next_lap,
            block,
            5 * BEAT,
        );
        assert_eq!(out[3 * BEAT + 100], ramp(100, 0).to_bits());
        assert!(skipped > 0.4, "{skipped} in blocks of {block}");
        // A clip of beats 0.5 to 2.5 under a loop over 2 to 3, entered at beat 2.6: no lap
        // passes the clip's start.
        let wrapped = || ramp_clip(0.5).with_length(BeatDuration::new(2.0));
        let (out, skipped) = same(
            || looped(playing(0, 2.6), 2.0, 3.0),
            wrapped,
            block,
            3 * BEAT,
        );
        // The wrap is 0.4 of a beat in, and lands a beat and a half into the clip.
        let wrap = BEAT * 2 / 5;
        assert_eq!(out[wrap + 100], ramp(BEAT * 3 / 2 + 100, 0).to_bits());
        assert!(skipped > 0.3, "{skipped} in blocks of {block}");
    }
}

/// A clip that never sounds again is not called, whatever the frames that pass.
#[test]
fn a_clip_behind_the_playhead_stays_asleep() {
    let mut setup = ClipTestSetup::<f32>::mono(playing(0, 100.0), ramp_clip(1.0));
    setup.node.honour_idle(true);
    setup.to(64);
    for _ in 0..1_000 {
        setup.block(512);
        assert!(setup.node.is_skipped());
    }
}

/// A committed latency change can move a node's output frame back, to where its clip sounds: it
/// is called there although it sleeps until something later, or for good.
#[test]
fn an_output_frame_that_moves_back_wakes_the_node() {
    let mut setup = ClipTestSetup::<f32>::mono(playing(0, 0.0), ramp_clip(1.0));
    setup.node.honour_idle(true);
    let port = setup.port;
    let mut at = |frame: usize| {
        let output = OutputFrame::new(Frame::new(frame as u64), Alignment::ZERO, Arrival::ZERO);
        setup.node.run(Samples::new(64), output).unwrap();
        (
            setup.node.is_skipped(),
            setup.node.audio_output(port).plane(0)[63],
        )
    };
    let past = 200_000;
    assert!(!at(past).0);
    assert!(at(past + 64).0);
    let (skipped, sample) = at(BEAT + 1_000);
    assert!(!skipped);
    // It comes in part way through the clip, so it fades in over the block.
    assert!((f64::from(sample) - mix(0.0, ramp(1_063, 0), 63)).abs() < 2e-6);
}

/// A streamed clip far off sleeps until the lookahead before it sounds, and its pages are in when
/// it does.
#[test]
fn a_sleeping_streamed_clip_is_woken_in_time_for_its_pages() {
    // Beat 4 is two seconds in, twice the lookahead.
    let start = 4 * BEAT;
    let mut session = streaming_with(
        ChannelMap::MONO,
        MemorySource::new(ramps(60_000, 1)),
        capacity(4_096),
        playing(0, 0.0),
    );
    let layout = SampleLayout::new(Samples::new(60_000)).unwrap();
    session
        .handle
        .set(ClipValue::streamed(layout, Beat::new(4.0)))
        .unwrap();
    let mut out = Rendering::over(&mut session.node);
    out.setup.honour_idle(true);
    let mut skipped = 0;
    while out.frame() < start + 30_000 {
        load(&mut session.feeder);
        out.block(512);
        skipped += usize::from(out.setup.is_skipped());
    }
    // A second of blocks of 512 is 93.
    assert!(skipped > 80, "{skipped} blocks skipped");
    assert_eq!(session.handle.readings.missing.get(), Lost { lost: 0 });
    for n in [0, 100, 20_000] {
        assert_eq!(f64::from(out.out[0][start + n]), ramp(n, 0), "frame {n}");
    }
}

/// A stretched clip, which has to be primed for what it is to sound: asleep it must miss none of
/// that.
#[cfg(feature = "fft")]
mod stretched {
    use crate::clip_test_setup::*;
    use crate::drive::{Built, ClipValue, memory_clip};
    use arc_lend::Publisher;
    use tutti_buffers::ChannelMap;
    use tutti_nodes_clip::{ClipAudio, VocoderSettings};
    use tutti_timeline::{At, Command, SecondsPerSecond, Segment, TimeMap};
    use tutti_units::{Beat, Frame, Samples, Seconds};

    /// The frame on which the clip from beat 0.3 starts.
    const START: usize = 7_200;
    const TO: usize = 40_000;

    /// A queued seek: told on frame `told`, to `beat`, due `ahead` frames later.
    #[derive(Clone, Copy)]
    struct Seek {
        told: usize,
        ahead: usize,
        beat: f64,
    }

    /// The output of a clip at `rate` times the speed, in blocks of `block`, and its unprepared
    /// starts.
    fn render(rate: f64, seek: Option<Seek>, block: usize, sleeps: bool) -> (Vec<u64>, u64) {
        let transport = Publisher::new(playing(0, 0.0));
        let built = Built::Kept(VocoderSettings::new());
        let (mut node, handle) = memory_clip(ChannelMap::MONO, &transport, built);
        let take = audio(200_000, 1, |n, _| {
            let mixed = (n as u32 ^ 0x5851_f42d).wrapping_mul(0x2c1b_3c6d);
            let noise = f64::from(mixed ^ (mixed >> 16)) / f64::from(u32::MAX) - 0.5;
            (0.3 * (n as f64 * 0.098).sin() + 0.25 * noise) as f32
        });
        let map = TimeMap::<Seconds>::new([Segment {
            start: Seconds::new(0.0),
            source: Seconds::new(0.0),
            slope: SecondsPerSecond::new(rate).unwrap(),
        }])
        .unwrap();
        let value: ClipValue = clip(ClipAudio::Float(take), 0.3).with_map(map);
        handle.set(value).unwrap();
        let mut setup = ClipTestSetup::over(&mut node, handle, transport);
        setup.node.honour_idle(sleeps);
        if let Some(seek) = seek {
            setup.uncut_to(seek.told, 1);
            setup.command(Command::Seek {
                to: Beat::new(seek.beat),
                at: At::Frame(Frame::new((seek.told + seek.ahead) as u64)),
            });
        }
        // Nothing cuts a block at the seek, as nothing does in a graph.
        setup.uncut_to(TO, block);
        let mut out: Vec<u64> = setup.mono_out().iter().map(|x| x.to_bits()).collect();
        out.truncate(TO);
        (out, setup.handle.readings.unprepared_starts.get().lost)
    }

    #[track_caller]
    fn same_as_awake(rate: f64, seek: Option<Seek>, block: usize) -> u64 {
        let (asleep, lost) = render(rate, seek, block, true);
        let (awake, lost_awake) = render(rate, seek, block, false);
        let context = format!("speed {rate}, blocks of {block}");
        assert_eq!(lost, lost_awake, "{context}");
        let differs = asleep.iter().zip(&awake).position(|(a, b)| a != b);
        assert_eq!(differs, None, "{context}");
        assert!(asleep[START..].iter().any(|&bits| bits != 0), "it sounds");
        lost
    }

    #[test]
    fn asleep_before_its_start_it_renders_what_a_called_node_does() {
        for rate in [0.25, 0.5, 1.0, 2.0, 4.0] {
            for block in [64, 512] {
                assert_eq!(same_as_awake(rate, None, block), 0, "speed {rate}");
            }
        }
    }

    /// A seek into the clip due around its start: both are to be primed for, one after the other.
    #[test]
    fn a_queued_seek_around_the_start_is_primed_for() {
        for rate in [0.25, 1.0, 4.0] {
            for ahead in [4_600, 4_714, 5_500] {
                for block in [64, 257, 512] {
                    let seek = Seek {
                        told: 3_303,
                        ahead,
                        beat: 1.717_208_333_333_333_2,
                    };
                    let lost = same_as_awake(rate, Some(seek), block);
                    assert_eq!(lost, 0, "speed {rate}, {ahead} ahead, blocks of {block}");
                }
            }
        }
    }

    /// A seek told a lead or more before it is due is primed for, asleep or not.
    #[test]
    fn a_queued_seek_given_its_lead_is_primed_for() {
        let lead = VocoderSettings::new().lead(Samples::new(512)).get();
        let unprepared: Vec<usize> = (lead..lead + 2_000)
            .step_by(16)
            .filter(|&ahead| {
                let seek = Seek {
                    told: 3_303,
                    ahead,
                    beat: 1.717_208_333_333_333_2,
                };
                render(0.25, Some(seek), 512, true).1 > 0
            })
            .collect();
        assert_eq!(unprepared, []);
    }
}
