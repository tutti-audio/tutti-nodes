//! The player: its trigger, release and speed, what it does at an end, a new value and a
//! removal, and what it refuses. A frame of the ramp is a figure worked out here.

use crate::clip_test_setup::*;
use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_dsp_sample::{Direction, Loop, LoopMode, SampleLayout};
use tutti_graph_controls::control_label;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, AudioInput, AudioOutput, OutputFrame, PrepareError, RenderConfig,
    RenderMode,
};
use tutti_nodes_clip::{ClipAudio, ClipError, Player, PlayerHandle, PlayerValue};
use tutti_nodes_contract::allocates_nothing;
use tutti_param::Controls;
use tutti_units::{Frame, PlaybackRate, SampleRate, Samples};

/// What a test drives into the trigger, the release and the control input, by frame.
#[derive(Clone, Copy)]
struct Signals {
    trigger: fn(usize) -> f32,
    release: fn(usize) -> f32,
    speed: fn(usize) -> f32,
}

const QUIET: Signals = Signals {
    trigger: |_| 0.0,
    release: |_| 0.0,
    speed: |_| 0.0,
};

struct Playing {
    node: NodeRig<f32>,
    ins: [AudioInput; 3],
    port: AudioOutput,
    handle: PlayerHandle<f32>,
    signals: Signals,
    out: Vec<Vec<f64>>,
}

impl Playing {
    fn new(channels: ChannelMap, signals: Signals) -> Self {
        let config = RenderConfig::default();
        let (mut player, handle) = Player::<f32>::new(&config, channels);
        let node = NodeRig::prepare(&mut player, config).unwrap();
        let ins = node.declaration().audio_inputs().indices().unwrap();
        let [port] = node.declaration().audio_outputs().indices().unwrap();
        Self {
            node,
            ins,
            port,
            handle,
            signals,
            out: vec![Vec::new()],
        }
    }

    /// A mono player of the whole of a ramp of `frames` frames.
    fn ramp(frames: usize, signals: Signals) -> Self {
        let mut setup = Self::new(ChannelMap::MONO, signals);
        setup.handle.set(whole(frames, 1)).unwrap();
        setup
    }

    fn frame(&self) -> usize {
        self.out[0].len()
    }

    fn output(&self) -> OutputFrame {
        let at = Frame::new(self.frame() as u64);
        let follows = (self.frame() > 0).then_some(at);
        OutputFrame::new(at, Alignment::ZERO, Arrival::ZERO).following(follows)
    }

    fn keep(&mut self) {
        let planes = self.node.audio_output(self.port);
        self.out.resize(planes.channels().count(), Vec::new());
        for (c, out) in self.out.iter_mut().enumerate() {
            out.extend(planes.plane(c).iter().map(|&x| f64::from(x)));
        }
    }

    fn block(&mut self, frames: usize) {
        let start = self.frame();
        let signals = [
            self.signals.trigger,
            self.signals.release,
            self.signals.speed,
        ];
        for (port, signal) in self.ins.into_iter().zip(signals) {
            let driven = (start..start + frames).any(|n| signal(n) != 0.0);
            if driven {
                let mut planes = self.node.audio_input_mut(port);
                for (k, sample) in planes.plane_mut(0)[..frames].iter_mut().enumerate() {
                    *sample = signal(start + k);
                }
            } else {
                self.node.silence_audio_input(port);
            }
        }
        let output = self.output();
        let node = &mut self.node;
        allocates_nothing(|| node.run(Samples::new(frames), output)).unwrap();
        self.keep();
    }

    /// Blocks of 256 frames, the last shorter, up to frame `to`.
    fn to(&mut self, to: usize) {
        while self.frame() < to {
            self.block(256.min(to - self.frame()));
        }
    }

    fn remove(&mut self, frames: usize) {
        let output = self.output();
        let node = &mut self.node;
        allocates_nothing(|| node.end(Samples::new(frames), output)).unwrap();
        self.keep();
    }

    fn mono_out(&self) -> &[f64] {
        &self.out[0]
    }
}

/// The whole of a ramp of `frames` frames of `channels` channels.
fn whole(frames: usize, channels: usize) -> PlayerValue<f32> {
    let layout = SampleLayout::new(Samples::new(frames)).unwrap();
    PlayerValue::new(ClipAudio::Float(ramps(frames, channels)), layout)
}

fn layout(frames: usize) -> SampleLayout {
    SampleLayout::new(Samples::new(frames)).unwrap()
}

/// High for the 10 frames from 100.
fn at_100(n: usize) -> f32 {
    f32::from(u8::from((100..110).contains(&n)))
}

#[test]
fn a_trigger_starts_on_its_frame() {
    let mut setup = Playing::ramp(
        60_000,
        Signals {
            trigger: at_100,
            ..QUIET
        },
    );
    setup.to(1_000);
    check(setup.mono_out(), 0..100, |_| 0.0);
    check(setup.mono_out(), 100..1_000, |n| ramp(n - 100, 0));
}

/// The trigger is high at 0.5 and low below it, a NaN keeps it where it was, and only a rise
/// starts. A retrigger fades what sounded under the new start, both at the speed of the control.
#[test]
fn a_rise_retriggers_and_a_level_does_not() {
    fn trigger(n: usize) -> f32 {
        match n {
            0..100 => 0.0,
            150 => f32::NAN,
            200..300 => 0.499,
            _ => 0.5,
        }
    }
    let mut setup = Playing::ramp(
        60_000,
        Signals {
            trigger,
            speed: |_| 1.0,
            ..QUIET
        },
    );
    setup.to(700);
    check(setup.mono_out(), 100..300, |n| ramp(2 * (n - 100), 0));
    check(setup.mono_out(), 300..700, |n| {
        let k = n - 300;
        tail(ramp(400 + 2 * k, 0), k) + ramp(2 * k, 0)
    });
}

#[test]
fn a_start_inside_the_sample_or_backwards_fades_in() {
    let trigger = Signals {
        trigger: at_100,
        ..QUIET
    };
    let mut inside = Playing::new(ChannelMap::MONO, trigger);
    let region = layout(60_000)
        .with_region(Samples::new(1_000)..Samples::new(60_000))
        .unwrap();
    let value = PlayerValue::new(ClipAudio::Float(ramps(60_000, 1)), region);
    inside.handle.set(value).unwrap();
    inside.to(400);
    check(inside.mono_out(), 100..400, |n| {
        mix(0.0, ramp(1_000 + n - 100, 0), n - 100)
    });

    let mut backwards = Playing::new(ChannelMap::MONO, trigger);
    let reversed = layout(60_000).with_direction(Direction::Reverse).unwrap();
    let value = PlayerValue::new(ClipAudio::Float(ramps(60_000, 1)), reversed);
    backwards.handle.set(value).unwrap();
    backwards.to(400);
    check(backwards.mono_out(), 100..400, |n| {
        mix(0.0, ramp(59_999 - (n - 100), 0), n - 100)
    });
}

/// The position is the sum of the rates of the frames before it: with a control input of
/// `n / 1000` octaves at frame `n`, `2^(n / 1000)` a frame from the trigger on.
#[test]
fn octave_modulation_gives_the_analytic_phase() {
    fn octaves(n: usize) -> f32 {
        n as f32 / 1_000.0
    }
    let mut setup = Playing::ramp(
        60_000,
        Signals {
            trigger: at_100,
            speed: octaves,
            ..QUIET
        },
    );
    setup.to(1_600);
    let mut position = 0.0f64;
    for n in 100..1_600 {
        let want = (position + 1.0) / 65_536.0;
        let out = setup.mono_out()[n];
        assert!((out - want).abs() < 2e-6, "frame {n}: {out} for {want}");
        position += f64::from(octaves(n)).exp2();
    }
}

#[test]
fn the_speed_cell_is_read_each_block_and_wakes_an_idle_player() {
    let mut setup = Playing::ramp(
        60_000,
        Signals {
            trigger: at_100,
            ..QUIET
        },
    );
    setup.to(512);
    setup.handle.speed().store(PlaybackRate::new(2.0).unwrap());
    setup.to(1_024);
    check(setup.mono_out(), 100..512, |n| ramp(n - 100, 0));
    check(setup.mono_out(), 512..1_024, |n| {
        ramp(412 + 2 * (n - 512), 0)
    });

    let mut idle = Playing::ramp(1_000, QUIET);
    idle.node.honour_idle(true);
    idle.to(512);
    assert!(idle.node.is_skipped());
    idle.handle.speed().store(PlaybackRate::new(2.0).unwrap());
    idle.block(64);
    assert!(!idle.node.is_skipped());
    idle.block(64);
    assert!(idle.node.is_skipped());
}

#[test]
fn a_release_leaves_the_loop() {
    let mut setup = Playing::new(
        ChannelMap::MONO,
        Signals {
            trigger: at_100,
            release: |n| f32::from(u8::from(n >= 4_400)),
            ..QUIET
        },
    );
    let looped = Loop::new(Samples::new(1_000)..Samples::new(2_000)).unwrap();
    let until = layout(60_000)
        .with_loop(LoopMode::UntilRelease(looped))
        .unwrap();
    let value = PlayerValue::new(ClipAudio::Float(ramps(60_000, 1)), until);
    setup.handle.set(value).unwrap();
    setup.to(7_000);
    check(setup.mono_out(), 100..4_400, |n| {
        let k = n - 100;
        ramp(if k < 2_000 { k } else { 1_000 + k % 1_000 }, 0)
    });
    // Position 1300 of the loop at the release, and straight on from there.
    check(setup.mono_out(), 4_400..7_000, |n| {
        ramp(1_300 + n - 4_400, 0)
    });
}

/// The end of a region inside the sample fades over what follows it; the end of the sample has
/// nothing after it. Either way the player then idles, and not before its tail is out.
#[test]
fn an_end_fades_and_then_idles() {
    let mut setup = Playing::new(
        ChannelMap::STEREO,
        Signals {
            trigger: at_100,
            ..QUIET
        },
    );
    let region = layout(60_000)
        .with_region(Samples::ZERO..Samples::new(400))
        .unwrap();
    let value = PlayerValue::new(ClipAudio::Float(ramps(60_000, 2)), region);
    setup.handle.set(value).unwrap();
    setup.node.honour_idle(true);
    // The region ends on frame 500, so its tail runs to 564.
    setup.to(256);
    setup.block(256);
    setup.block(64);
    assert!(!setup.node.is_skipped());
    setup.to(1_024);
    assert!(setup.node.is_skipped());
    for (c, out) in setup.out.iter().enumerate() {
        check(out, 100..500, |n| ramp(n - 100, c));
        check(out, 500..1_024, |n| tail(ramp(400 + (n - 500), c), n - 500));
    }

    let mut short = Playing::ramp(
        400,
        Signals {
            trigger: at_100,
            ..QUIET
        },
    );
    short.to(700);
    check(short.mono_out(), 100..500, |n| ramp(n - 100, 0));
    check(short.mono_out(), 500..700, |_| 0.0);
}

/// A `set` fades what sounds under silence, run on at the last rate; the next trigger plays the
/// new value.
#[test]
fn a_set_stops_what_sounds() {
    fn twice(n: usize) -> f32 {
        f32::from(u8::from((0..10).contains(&n) || (900..910).contains(&n)))
    }
    let mut setup = Playing::ramp(
        60_000,
        Signals {
            trigger: twice,
            speed: |_| 1.0,
            ..QUIET
        },
    );
    setup.to(640);
    let quarter = audio(60_000, 1, |_, _| 0.25f32);
    let generation = setup
        .handle
        .set(PlayerValue::new(ClipAudio::Float(quarter), layout(60_000)))
        .unwrap();
    assert!(!setup.handle.running().generation.has_reached(generation));
    setup.to(1_200);
    assert!(setup.handle.running().generation.has_reached(generation));
    // The first block after the set, not the last one rendered.
    assert_eq!(setup.handle.running().since, Frame::new(640));
    check(setup.mono_out(), 0..640, |n| ramp(2 * n, 0));
    check(setup.mono_out(), 640..900, |n| {
        tail(ramp(1_280 + 2 * (n - 640), 0), n - 640)
    });
    check(setup.mono_out(), 900..1_200, |_| 0.25);
}

/// Whether a sound is playing is the reading as of the last block: from the block of the trigger
/// to the block in which it ends, its fade not counted, and not after a `set`.
#[test]
fn is_playing_follows_the_sound() {
    fn thrice(n: usize) -> f32 {
        let high = (100..110).contains(&n) || (300..310).contains(&n) || (900..910).contains(&n);
        f32::from(u8::from(high))
    }
    let mut setup = Playing::new(
        ChannelMap::MONO,
        Signals {
            trigger: thrice,
            ..QUIET
        },
    );
    let region = layout(60_000)
        .with_region(Samples::ZERO..Samples::new(400))
        .unwrap();
    let value = PlayerValue::new(ClipAudio::Float(ramps(60_000, 1)), region);
    setup.handle.set(value).unwrap();
    setup.to(64);
    assert!(!setup.handle.is_playing());
    setup.to(128);
    assert!(setup.handle.is_playing());
    // Retriggered on frame 300, so it ends on frame 700.
    setup.to(640);
    assert!(setup.handle.is_playing());
    setup.to(704);
    assert!(
        !setup.handle.is_playing(),
        "the fade is not a sound playing"
    );

    setup.to(960);
    assert!(setup.handle.is_playing());
    let generation = setup.handle.set(whole(60_000, 1)).unwrap();
    assert!(setup.handle.is_playing(), "the node has not rendered since");
    setup.to(1_024);
    assert!(setup.handle.running().generation.has_reached(generation));
    assert!(!setup.handle.is_playing());
}

#[test]
fn is_playing_is_false_after_a_removal_and_a_new_prepare() {
    let trigger = Signals {
        trigger: at_100,
        ..QUIET
    };
    let mut removed = Playing::ramp(60_000, trigger);
    removed.to(512);
    assert!(removed.handle.is_playing());
    removed.remove(64);
    assert!(!removed.handle.is_playing());

    let config = RenderConfig::default();
    let (mut player, mut handle) = Player::<f32>::new(&config, ChannelMap::MONO);
    handle.set(whole(60_000, 1)).unwrap();
    let mut node = NodeRig::prepare(&mut player, config).unwrap();
    let [trigger, _, _] = node.declaration().audio_inputs().indices().unwrap();
    node.audio_input_mut(trigger).plane_mut(0).fill(1.0);
    let at = OutputFrame::new(Frame::new(0), Alignment::ZERO, Arrival::ZERO);
    node.run(Samples::new(64), at).unwrap();
    assert!(handle.is_playing());
    drop(node);
    NodeRig::<f32>::prepare(&mut player, RenderConfig::default()).unwrap();
    assert!(!handle.is_playing());
}

#[test]
fn a_removal_fades_what_sounds() {
    for block in [64, 32] {
        let mut setup = Playing::ramp(
            60_000,
            Signals {
                trigger: at_100,
                ..QUIET
            },
        );
        setup.to(512);
        setup.remove(block);
        check(setup.mono_out(), 512..512 + block, |n| {
            let k = n - 512;
            ramp(412 + k, 0) * (block - k) as f64 / block as f64
        });
    }
    let mut quiet = Playing::ramp(60_000, QUIET);
    quiet.to(512);
    quiet.remove(64);
    check(quiet.mono_out(), 512..576, |_| 0.0);
}

#[test]
fn refusals_are_by_name_and_change_nothing() {
    let mut setup = Playing::ramp(
        60_000,
        Signals {
            trigger: at_100,
            ..QUIET
        },
    );
    assert_eq!(
        setup.handle.set(whole(100, 2)),
        Err(ClipError::Width {
            audio: ChannelCount::STEREO,
            port: ChannelCount::MONO,
        })
    );
    let misfit = PlayerValue::new(ClipAudio::Float(ramps(100, 1)), layout(99));
    assert_eq!(
        setup.handle.set(misfit),
        Err(ClipError::Layout {
            layout: Samples::new(99),
            audio: Samples::new(100),
        })
    );
    let other = std::sync::Arc::new(tutti_buffers::AudioBuf::from_mono(
        SampleRate::HZ_44100,
        &[0.0f32; 100],
    ));
    assert_eq!(
        setup
            .handle
            .set(PlayerValue::new(ClipAudio::Float(other), layout(100))),
        Err(ClipError::Rate {
            audio: SampleRate::HZ_44100,
            session: RATE,
        })
    );
    setup.to(400);
    check(setup.mono_out(), 100..400, |n| ramp(n - 100, 0));

    let config = RenderConfig::default();
    let other_rate = RenderConfig::new(
        SampleRate::HZ_44100,
        config.max_block(),
        RenderMode::Realtime,
    );
    let (mut player, _handle) = Player::<f32>::new(&config, ChannelMap::MONO);
    let refused = |result: Result<NodeRig<f32>, PrepareError>, want: ClipError| {
        let message = result.map(|_| ()).unwrap_err().to_string();
        assert!(message.contains(&want.to_string()), "{message}");
    };
    refused(
        NodeRig::prepare(&mut player, other_rate),
        ClipError::PreparedRate {
            prepared: SampleRate::HZ_44100,
            built: RATE,
        },
    );
    let first = NodeRig::<f32>::prepare(&mut player, RenderConfig::default()).unwrap();
    refused(
        NodeRig::prepare(&mut player, RenderConfig::default()),
        ClipError::InUse,
    );
    drop(first);
    NodeRig::<f32>::prepare(&mut player, RenderConfig::default()).unwrap();
}

#[test]
fn the_handle_lists_the_speed_and_its_input() {
    let setup = Playing::new(ChannelMap::MONO, QUIET);
    let [_trigger, _release, speed] = setup.ins;
    let params = setup.handle.params();
    let [param] = &params[..] else {
        panic!("{params:?}");
    };
    assert_eq!(param.name(), "speed");
    let label = control_label(param.cell());
    assert_eq!(
        setup.node.declaration().find_audio_input(label),
        Some(speed)
    );
}
