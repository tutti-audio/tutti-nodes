//! A seeded series of everything that moves a playing clip's path, over a clip and a stretched
//! one: no step in the output is larger than the tone's own and a fade's together.

use crate::rig::*;
use tutti_buffers::ChannelMap;
use tutti_timeline::{Playback, SecondsPerSecond, Segment, TimeMap, Transport};
use tutti_units::{Beat, Gain, Seconds};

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

/// Runs the series of `seed` over `rig`, whose value `set` sets, and returns the largest step and
/// the event it came after.
fn series<H>(rig: &mut Rig<f32, H>, seed: u64, set: impl Fn(&mut H, Place)) -> (f64, String) {
    let mut random = Random(seed);
    let mut place = Place {
        offset: 0,
        gain: 1.0,
    };
    let (mut bpm, mut beat) = (120.0, 0.25);
    set(&mut rig.handle, place);
    let mut worst = (0.0, String::new());
    // The loop, while one is on.
    let mut round: Option<(f64, f64)> = None;
    let rolling = |bpm: f64, since: usize, beat: f64, round: Option<(f64, f64)>| -> Transport {
        let playing = transport(bpm, rolls(since, beat));
        round.map_or(playing.clone(), |(from, to)| {
            looped(playing.clone(), from, to)
        })
    };
    rig.publish(rolling(bpm, 0, beat, round));
    rig.to(3_000);
    let mut since = 0;
    for event in 0..80 {
        let from = rig.frame();
        let at = rig.output_frame();
        let what = match random.below(8) {
            0 => {
                (since, beat) = (at, 0.05 + random.below(2_000) as f64 / 1_000.0);
                rig.publish(rolling(bpm, since, beat, round));
                "locate"
            }
            1 => {
                beat = 0.05 + random.below(2_000) as f64 / 1_000.0;
                rig.publish(transport(
                    bpm,
                    Playback::Stopped {
                        beat: Beat::new(beat),
                    },
                ));
                rig.to(from + 1 + random.below(3_000) as usize);
                since = rig.output_frame();
                rig.publish(rolling(bpm, since, beat, round));
                "stop and roll"
            }
            2 => {
                // The playhead's beat moves with the tempo, and the clip's seconds with it.
                bpm = 100.0 + random.below(41) as f64;
                rig.publish(rolling(bpm, since, beat, round));
                "tempo"
            }
            3 => {
                place.offset = random.below(4_000) as usize;
                set(&mut rig.handle, place);
                "place"
            }
            4 => {
                place.gain = if place.gain == 1.0 { 0.5 } else { 1.0 };
                set(&mut rig.handle, place);
                "gain"
            }
            5 => {
                // A loop on, down to little more than a block, or off again.
                let from = 0.05 + random.below(1_000) as f64 / 1_000.0;
                round = match round {
                    None => Some((from, from + 0.03 + random.below(500) as f64 / 1_000.0)),
                    Some(_) => None,
                };
                (since, beat) = (at, from);
                rig.publish(rolling(bpm, since, beat, round));
                "loop"
            }
            6 => {
                // The playhead dragged: seeks some milliseconds apart.
                for _ in 0..10 {
                    since = rig.output_frame();
                    beat = 0.05 + random.below(2_000) as f64 / 1_000.0;
                    rig.publish(rolling(bpm, since, beat, round));
                    rig.to(rig.frame() + 64 + random.below(400) as usize);
                }
                "drag"
            }
            _ => {
                let back = (rig.output_frame() - since).min(5_000) as u64;
                let by = random.below(5_000 + back + 1) as i64 - back as i64;
                rig.skip(by);
                "latency"
            }
        };
        // Some before the last one's fade is done, and some before a bridge is.
        let gap = [63, 900, 3_000, 3_000][random.below(4) as usize];
        rig.to(rig.frame() + 1 + random.below(gap) as usize);
        let out = rig.mono_out();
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
        let mut plain = Rig::new(ChannelMap::MONO, stopped(0.0));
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
    use tutti_graph_node::RenderConfig;
    use tutti_nodes_clip::tutti_dsp_stft::HopOffset;
    use tutti_nodes_clip::{Publisher, StretchedClip, StretchedClipValue, VocoderSettings};

    let transport = Publisher::new(stopped(0.0));
    let (mut node, handle) = StretchedClip::new(
        &RenderConfig::default(),
        ChannelMap::MONO,
        &transport,
        VocoderSettings::new(HopOffset::spread(1)),
    );
    let mut rig: Rig<f32, _> = Rig::over(&mut node, handle, transport);
    let layout = tutti_dsp_sample::SampleLayout::new(tones.frames()).unwrap();
    series(&mut rig, seed, |handle, at| {
        let value = StretchedClipValue::new(tones.clone(), layout, Beat::new(0.0))
            .with_map(map(at.offset))
            .with_gain(Gain::new(at.gain));
        handle.set(value).unwrap();
    })
}
