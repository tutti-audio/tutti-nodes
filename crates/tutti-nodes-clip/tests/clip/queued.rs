//! Changes queued on the transport, published once and taken inside blocks. At 120 BPM a beat is
//! 24 000 frames.

use crate::clip_test_setup::*;
use crate::drive::ClipValue;
use crate::not_loaded::whole;
use crate::streamed::*;
use tutti_buffers::ChannelMap;
use tutti_nodes_clip::ClipAudio;
use tutti_nodes_clip::tutti_nodes_stream::MemorySource;
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, LoopRegion, Machine, StopMode};
use tutti_units::{Beat, Bpm, Frame};

/// A block that every frame of a [`song`] is inside of.
const BLOCK: usize = 384;

const END: usize = 48_000;

/// A start, a slower tempo, a seek into a loop, a stop, a seek, and a start again.
fn song(at: impl Fn(u64) -> At) -> Vec<(u64, Command)> {
    let slower = TempoMap::constant(Bpm::new(90.0).unwrap());
    let region = LoopRegion::new(Beat::new(5.0), Beat::new(5.5)).unwrap();
    let to = Beat::new;
    vec![
        (2_510, Command::Play { at: at(2_510) }),
        (
            9_510,
            Command::Tempo {
                map: slower,
                at: at(9_510),
            },
        ),
        (
            15_010,
            Command::Seek {
                to: to(5.25),
                at: at(15_010),
            },
        ),
        (
            15_010,
            Command::Loop {
                region: Some(region),
                at: at(15_010),
            },
        ),
        (
            32_010,
            Command::Stop {
                mode: StopMode::Pause,
                at: at(32_010),
            },
        ),
        (
            37_010,
            Command::Seek {
                to: to(2.0),
                at: at(37_010),
            },
        ),
        (39_510, Command::Play { at: at(39_510) }),
    ]
}

/// A machine stopped on beat 0 with all of `commands` queued.
fn queued(commands: Vec<(u64, Command)>) -> Machine {
    let mut machine = Machine::new(stopped(0.0));
    for (_, command) in commands {
        machine.command(command, Frame::ZERO).unwrap();
    }
    machine
}

/// What a clip of a long ramp plays when each change of the song is made as its frame comes.
fn as_they_come() -> Vec<f64> {
    let value = clip(ClipAudio::Float(ramps(LONG, 1)), 0.0);
    let mut setup = ClipTestSetup::mono(stopped(0.0), value);
    for (frame, command) in song(|_| At::NextBlock) {
        setup.to(frame as usize);
        setup.command(command);
    }
    setup.to(END);
    setup.out.remove(0)
}

fn on_frame(frame: u64) -> At {
    At::Frame(Frame::new(frame))
}

/// Each change is heard on its frame, inside a block, whether or not the clip sleeps before it.
#[test]
fn a_clip_plays_a_queued_song_as_one_made_as_it_comes() {
    let want = as_they_come();
    for skips in [false, true] {
        let value = clip(ClipAudio::Float(ramps(LONG, 1)), 0.0);
        let mut setup = ClipTestSetup::mono(queued(song(on_frame)).transport().clone(), value);
        setup.node.honour_idle(skips);
        setup.uncut_to(END, BLOCK);
        check(setup.mono_out(), 0..END, |n| want[n]);
        // From the source's first frame, on the frame of the start.
        check(setup.mono_out(), 2_510..9_510, |n| ramp(n - 2_510, 0));
    }
}

/// The same song streamed: what each change brings is loaded before its frame.
#[test]
fn a_streamed_clip_loads_a_queued_song_ahead() {
    let want = as_they_come();
    let source = MemorySource::new(ramps(LONG, 1));
    let machine = queued(song(on_frame));
    let start = machine.transport().clone();
    let mut streamed = streaming_with(ChannelMap::MONO, source, short_sighted(), start);
    streamed.handle.set(whole(LONG)).unwrap();
    let mut out = Rendering::over(&mut streamed.node);
    while out.frame() < END {
        load(&mut streamed.feeder);
        out.block(BLOCK);
    }
    assert_eq!(streamed.handle.readings.missing.get().lost, 0);
    let out: Vec<f64> = out.out[0].iter().map(|&x| f64::from(x)).collect();
    check(&out, 0..END, |n| want[n]);
}

/// While the transport stands, a clip is prepared for the place it plays from next: where a queued
/// start plays from, and without one where the last seek queued goes.
#[test]
fn a_stopped_clip_is_prepared_for_the_place_it_plays_from_next() {
    for starts in [true, false] {
        let seek = |to, at| Command::Seek {
            to: Beat::new(to),
            at: on_frame(at),
        };
        let mut commands = vec![(10_000, seek(5.0, 10_000))];
        if starts {
            commands.push((
                12_000,
                Command::Play {
                    at: on_frame(12_000),
                },
            ));
        } else {
            commands.push((12_000, seek(7.0, 12_000)));
        }
        let machine = queued(commands);
        let source = MemorySource::new(ramps(LONG, 1));
        let start = machine.transport().clone();
        let last = start.at(Frame::new(u64::MAX)).locate_id();
        assert_ne!(last, start.locate_id());
        let mut streamed = streaming_with(ChannelMap::MONO, source, short_sighted(), start);
        streamed.handle.set(whole(LONG)).unwrap();
        let mut out = Rendering::over(&mut streamed.node);
        out.block(64);
        assert_eq!(streamed.handle.prepared(), None, "nothing is loaded");
        load(&mut streamed.feeder);
        out.block(64);
        assert_eq!(streamed.handle.prepared(), Some(last), "a start: {starts}");
    }
}

/// As many changes as a transport holds, all in one block.
fn crowd() -> Vec<(u64, Command)> {
    let seek = |k: u64| Command::Seek {
        to: Beat::new((k % 7) as f64 / 2.0),
        at: on_frame(100 + 10 * k),
    };
    let start = Command::Play { at: on_frame(20) };
    let seeks = (1..Machine::CAPACITY as u64).map(|k| (100 + 10 * k, seek(k)));
    std::iter::once((20, start)).chain(seeks).collect()
}

/// A full queue in one block takes every change on its frame and allocates nothing.
#[test]
fn a_block_takes_a_full_queue() {
    let machine = queued(crowd());
    let last = 100 + 10 * (Machine::CAPACITY - 1);
    let beat = ((Machine::CAPACITY - 1) % 7) * 12_000;
    let value: ClipValue = clip(ClipAudio::Float(ramps(LONG, 1)), 0.0);
    let mut setup = ClipTestSetup::mono(machine.transport().clone(), value);
    setup.uncut_to(512, 512);
    setup.uncut_to(1_024, 512);
    check(setup.mono_out(), last + 64..1_024, |n| {
        ramp(n - last + beat, 0)
    });
}
