//! A seeded series of everything that moves a playing clip's path, over a clip and a stretched
//! one: no step in the output is larger than the tone's own and a fade's together.

use crate::clip_test_setup::*;
use tutti_buffers::ChannelMap;
use tutti_timeline::{At, Command, LoopRegion, SecondsPerSecond, Segment, StopMode, TimeMap};
use tutti_units::{Beat, Frame, Gain, Seconds};

fn region(from: f64, to: f64) -> LoopRegion {
    LoopRegion::new(Beat::new(from), Beat::new(to)).unwrap()
}

/// The source frames of the tone: more than the series reaches.
const FRAMES: usize = 200_000;

/// The step of a tone of amplitude 0.5 and period 64, and that of a fade of 64 frames between two
/// of them.
const STEP: f64 = 0.0491 + 1.0 / 64.0 + 0.001;

fn tone(n: usize) -> f64 {
    0.5 * (n as f64 * std::f64::consts::TAU / 64.0).sin()
}

/// Marsaglia's xorshift.
struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// What the clip under the series is: its place in the source, and its level.
#[derive(Clone, Copy)]
struct Place {
    offset: usize,
    gain: f64,
}

/// The source `offset` frames on, at speed 1.
fn map(offset: usize) -> TimeMap<Seconds> {
    TimeMap::new([Segment {
        start: Seconds::new(0.0),
        source: Seconds::new(offset as f64 / 48_000.0),
        slope: SecondsPerSecond::new(1.0).unwrap(),
    }])
    .unwrap()
}

/// Runs the series of `seed` over `setup`, whose value `set` sets, and returns the largest step and
/// the event it came after.
fn series<H>(
    setup: &mut ClipTestSetup<f32, H>,
    seed: u64,
    set: impl Fn(&mut H, Place),
) -> (f64, String) {
    let mut random = Random(seed);
    let mut place = Place {
        offset: 0,
        gain: 1.0,
    };
    set(&mut setup.handle, place);
    let mut worst = (0.0, String::new());
    setup.roll_at(0.25);
    setup.to(3_000);
    // The output frame the last move was made at, for how far back the frames may skip.
    let mut since = 0;
    let mut looping = false;
    let beat_of = |random: &mut Random| 0.05 + random.below(2_000) as f64 / 1_000.0;
    for event in 0..120 {
        let from = setup.frame();
        let at = setup.output_frame();
        let what = match random.below(13) {
            0 => {
                since = at;
                setup.seek(beat_of(&mut random));
                "locate"
            }
            1 => {
                setup.stop_on(beat_of(&mut random));
                setup.to(from + 1 + random.below(3_000) as usize);
                since = setup.output_frame();
                setup.play();
                "stop and roll"
            }
            2 => {
                // The playhead's beat moves with the tempo, and the clip's seconds with it.
                setup.command(tempo(100.0 + random.below(41) as f64));
                "tempo"
            }
            3 => {
                place.offset = random.below(4_000) as usize;
                set(&mut setup.handle, place);
                "place"
            }
            4 => {
                place.gain = if place.gain == 1.0 { 0.5 } else { 1.0 };
                set(&mut setup.handle, place);
                "gain"
            }
            5 => {
                // A loop on, down to little more than a block, or off again: alone, or with a
                // seek into it in the same block.
                let from = 0.05 + random.below(1_000) as f64 / 1_000.0;
                looping = !looping;
                let length = 0.03 + random.below(500) as f64 / 1_000.0;
                setup.command(Command::Loop {
                    region: looping.then(|| region(from, from + length)),
                    at: At::NextBlock,
                });
                if random.below(2) == 0 {
                    setup.seek(from);
                }
                "loop"
            }
            6 => {
                // The playhead dragged: seeks some milliseconds apart.
                for _ in 0..10 {
                    since = setup.output_frame();
                    setup.seek(beat_of(&mut random));
                    setup.to(setup.frame() + 64 + random.below(400) as usize);
                }
                "drag"
            }
            7 => {
                // To the place it is on.
                let here = setup.machine.transport().position_at(Frame::new(at as u64));
                setup.seek(here.beat.get());
                "seek in place"
            }
            8 => {
                setup.seek(beat_of(&mut random));
                setup.seek(beat_of(&mut random));
                "two seeks in a block"
            }
            9 => {
                // A seek and a stop in one block, either first, and then a play.
                let stop = Command::Stop {
                    at: At::NextBlock,
                    mode: StopMode::Pause,
                };
                if random.below(2) == 0 {
                    setup.seek(beat_of(&mut random));
                    setup.command(stop);
                } else {
                    setup.command(stop);
                    setup.seek(beat_of(&mut random));
                }
                if random.below(2) == 0 {
                    setup.to(setup.frame() + 64 + random.below(1_000) as usize);
                }
                since = setup.output_frame();
                setup.play();
                "seek and stop"
            }
            10 => {
                // A seek queued far enough ahead to be primed for, or not, on a frame or on a
                // beat; before it lands it is left to come, overtaken, moved by a new tempo or
                // met by a stop, or a loop changes under it.
                let ahead = 64 + random.below(12_000);
                let beat = setup
                    .transport
                    .current()
                    .position_at(Frame::new(at as u64))
                    .beat;
                let due = match random.below(4) {
                    0 => At::Beat(Beat::new(beat.get() + ahead as f64 / BEAT as f64)),
                    _ => At::Frame(Frame::new(at as u64 + ahead)),
                };
                setup.command(Command::Seek {
                    to: Beat::new(beat_of(&mut random)),
                    at: due,
                });
                setup.to(setup.frame() + random.below(ahead) as usize);
                match random.below(6) {
                    0 => {
                        looping = !looping;
                        let from = 0.05 + random.below(1_000) as f64 / 1_000.0;
                        setup.command(Command::Loop {
                            region: looping.then(|| region(from, from + 0.3)),
                            at: At::NextBlock,
                        });
                    }
                    1 => setup.seek(beat_of(&mut random)),
                    2 => {
                        let bpm = 100.0 + random.below(41) as f64;
                        setup.command(tempo(bpm));
                    }
                    3 => {
                        setup.command(Command::Stop {
                            mode: StopMode::Pause,
                            at: At::NextBlock,
                        });
                        setup.to(setup.frame() + random.below(3_000) as usize);
                        since = setup.output_frame();
                        setup.play();
                    }
                    _ => {}
                }
                setup.to(setup.frame() + random.below(ahead + 3_000) as usize);
                "queued seek"
            }
            11 => {
                // A loop shorter than a priming where the playhead is not: beats ahead of it,
                // or behind it.
                let here = setup
                    .transport
                    .current()
                    .position_at(Frame::new(at as u64))
                    .beat
                    .get();
                let ahead = random.below(3) > 0;
                let from = if ahead {
                    here + 0.5 + random.below(2_000) as f64 / 1_000.0
                } else {
                    (here - 0.5).max(0.0)
                };
                let length = 0.03 + random.below(100) as f64 / 1_000.0;
                looping = true;
                setup.command(Command::Loop {
                    region: Some(region(from, from + length)),
                    at: At::NextBlock,
                });
                "short loop away"
            }
            _ => {
                let back = (setup.output_frame() - since).min(5_000) as u64;
                let by = random.below(5_000 + back + 1) as i64 - back as i64;
                setup.skip(by);
                "latency"
            }
        };
        // Some before the last one's fade is done, and some before a unit-step fill is.
        let gap = [63, 900, 3_000, 3_000][random.below(4) as usize];
        setup.to(setup.frame() + 1 + random.below(gap) as usize);
        let out = setup.mono_out();
        for n in from.max(1)..out.len() {
            let step = (out[n] - out[n - 1]).abs();
            if step > worst.0 {
                worst = (step, format!("frame {n}, after event {event}: {what}"));
            }
        }
    }
    worst
}

#[test]
fn no_move_of_the_path_steps() {
    for seed in [1, 0x9e37_79b9_7f4a_7c15, 0x1234_5678_9abc] {
        let mut plain = ClipTestSetup::new(ChannelMap::MONO, stopped(0.0));
        let tones = ClipAudioOf::tones();
        let (step, when) = series(&mut plain, seed, |handle, at| {
            let value = clip(tones.clone(), 0.0)
                .with_map(map(at.offset))
                .with_gain(Gain::new(at.gain));
            handle.set(value).unwrap();
        });
        assert!(step < STEP, "plain, seed {seed}: {step} at {when}");
        #[cfg(feature = "fft")]
        {
            let (step, when) = stretched(seed, &tones);
            assert!(step < STEP, "stretched, seed {seed}: {step} at {when}");
        }
    }
}

struct ClipAudioOf;

impl ClipAudioOf {
    fn tones() -> tutti_nodes_clip::ClipAudio<f32> {
        tutti_nodes_clip::ClipAudio::Float(audio(FRAMES, 1, |n, _| tone(n) as f32))
    }
}

#[cfg(feature = "fft")]
fn stretched(seed: u64, tones: &tutti_nodes_clip::ClipAudio<f32>) -> (f64, String) {
    use crate::drive::{Built, ClipValue, memory_clip};
    use tutti_nodes_clip::VocoderSettings;

    let transport = arc_lend::Publisher::new(stopped(0.0));
    let (mut node, handle) = memory_clip(
        ChannelMap::MONO,
        &transport,
        Built::Kept(VocoderSettings::new()),
    );
    let mut setup: ClipTestSetup<f32, _> = ClipTestSetup::over(&mut node, handle, transport);
    let layout = tutti_dsp_sample::SampleLayout::new(tones.frames()).unwrap();
    series(&mut setup, seed, |handle, at| {
        let value = ClipValue::new(tones.clone(), layout, Beat::new(0.0))
            .with_map(map(at.offset))
            .with_gain(Gain::new(at.gain));
        handle.set(value).unwrap();
    })
}
