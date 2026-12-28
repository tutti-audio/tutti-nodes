//! The longest [`ClipPlayer::process`] call of a jump back to near the end of a clip that was
//! played through, in blocks of 256 frames to an output that takes 1 024 packets a block: of a
//! common clip (16 Channels with a General MIDI status and no tunings), of 60 000 events over 16
//! Groups, and of 127 tuning programs with every key retuned. And a whole paced walk of the
//! receiver a player reads by, with every setting of 16 Channels away from where it starts, and
//! the walk that returns those to the start before it goes on.
//!
//! Which call that is is found by timing each call of the jump 20 times and taking the least
//! time of each; the figure is that call's, timed alone.
//!
//! On a 32-thread x86-64 Linux machine that had other work, a call takes about 0.06 ms for the
//! common clip, 0.6 ms for the 16 Groups and 0.7 ms for the tuning programs, against the
//! 5.3 ms a block of 256 frames lasts at 48 kHz. Each paced walk is some 1 850 packets in one
//! call, and takes 0.75 ms with the return to the start or without it.

use std::hint::black_box;
use std::num::NonZeroUsize;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use tutti_general_midi::mpe::{ChaseCursor, Checkpoint, Receiver};
use tutti_general_midi::receiver::{Config, GeneralMidi, Level2, Modes};
use tutti_midi_effects::tutti_midi_file::clip::Timeline;
use tutti_midi_effects::tutti_timeline::{Command, Machine, Playback, Transport};
use tutti_midi_effects::{ClipPlayer, ClipTimeline, MidiClipConfig};
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::{MidiChannel, U7, U14, channel_voice};
use tutti_tempo::TempoMap;
use tutti_ump::{Address, Group, Message, Ump, sysex7};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples, Semitones};
use tutti_universal_sysex::tuning::Capacity;
use tutti_universal_sysex::{DeviceId, universal};

const BLOCK: u64 = 256;
/// The frames of a beat at 120 beats per minute and 48 kHz.
const BEAT: u64 = 24_000;
const ROOM: usize = 1_024;

fn clip(packets: Vec<(f64, Ump)>) -> ClipTimeline {
    let mut timeline = Timeline::default();
    timeline.packets = packets
        .into_iter()
        .map(|(beat, packet)| (Beat::new(beat), packet))
        .collect();
    ClipTimeline::try_from(&timeline).expect("a clip")
}

fn voice(group: u8, channel: u8, message: channel_voice::Message) -> Ump {
    let address = Address {
        group: Group::new(group).expect("a Group"),
        channel: MidiChannel::new(channel).expect("a Channel"),
    };
    Ump::from(Message::midi1(address, message))
}

fn change(group: u8, channel: u8, controller: u8, value: u8) -> Ump {
    let controller = ControllerNumber::new(controller).expect("a controller");
    let value = U7::new(value).expect("a value");
    voice(
        group,
        channel,
        channel_voice::Message::ControlChange { controller, value },
    )
}

const NOTE_AT: f64 = 7.5;

fn note() -> Ump {
    let key = channel_voice::NoteNumber::new(60).expect("a key");
    let velocity = U7::new(100).expect("a velocity");
    voice(0, 0, channel_voice::Message::note_on(key, velocity))
}

/// 16 Channels, each with a bank, a program, a pitch bend range and the controllers a General
/// MIDI file sets, and 4 000 changes of expression and the wheel after.
fn common() -> ClipTimeline {
    let mut packets = Vec::new();
    for channel in 0..16 {
        let start = [
            (0, 121),
            (32, 0),
            (7, 90),
            (10, 30),
            (11, 110),
            (91, 40),
            (93, 20),
            (1, 5),
            (64, 127),
            (101, 0),
            (100, 0),
            (6, 2),
        ];
        packets
            .extend(start.map(|(controller, value)| (0.0, change(0, channel, controller, value))));
        let program = U7::new(channel).expect("a program");
        let program = voice(0, channel, channel_voice::Message::ProgramChange(program));
        packets.push((0.0, program));
    }
    packets.extend((0..4_000).map(|i| {
        let channel = (i % 16) as u8;
        let beat = f64::from(i) / 600.0;
        let packet = if i % 2 == 0 {
            change(0, channel, 11, (i % 128) as u8)
        } else {
            let bend = U14::new((i % 16_384) as u16).expect("a bend");
            voice(0, channel, channel_voice::Message::PitchBend(bend))
        };
        (beat, packet)
    }));
    packets.push((NOTE_AT, note()));
    clip(packets)
}

fn many_groups() -> ClipTimeline {
    let mut packets: Vec<(f64, Ump)> = (0..60_000_u32)
        .map(|i| {
            let controller = [1, 7, 10, 11, 64, 71, 74, 91][(i / 32 % 8) as usize];
            let packet = change(
                (i % 16) as u8,
                (i / 16 % 2) as u8,
                controller,
                (i % 128) as u8,
            );
            (f64::from(i) / 9_000.0, packet)
        })
        .collect();
    packets.push((NOTE_AT, note()));
    clip(packets)
}

fn tunings() -> ClipTimeline {
    let mut packets = Vec::new();
    for program in 1..=127_u8 {
        let mut payload = vec![0x7F, 0x7F, 0x08, 0x02, program, 127];
        payload.extend((0..127).flat_map(|key| [key, 126 - key, 0x40, 0]));
        let payload = sysex7::Payload::try_from(payload.as_slice()).expect("a payload");
        let beat = f64::from(program) / 1_000.0;
        packets.extend(sysex7::Packets::from_payload(Group::MIN, payload).map(|p| (beat, p)));
    }
    packets.extend([
        (0.2, change(0, 0, 101, 0)),
        (0.3, change(0, 0, 100, 3)),
        (0.3, change(0, 0, 6, 5)),
        (NOTE_AT, note()),
    ]);
    clip(packets)
}

fn rolling() -> Transport {
    Transport::new(
        TempoMap::constant(Bpm::new(120.0).expect("a tempo")),
        Default::default(),
        SampleRate::HZ_48000,
        Samples::new(BLOCK as usize),
    )
    .with_playback(Playback::Playing {
        since: Frame::ZERO,
        from: Beat::ZERO,
    })
    .expect("a beat")
}

/// One block from frame `from`; how long the call took.
fn call(
    player: &mut ClipPlayer,
    clip: &ClipTimeline,
    transport: &Transport,
    from: u64,
) -> Duration {
    let mut room = ROOM;
    let frames = Frame::new(from)..Frame::new(from + BLOCK);
    let start = Instant::now();
    player.process(
        clip,
        &MidiClipConfig::new(Beat::ZERO),
        transport,
        frames,
        |at, packet| {
            let taken = room > 0;
            if taken {
                room -= 1;
                black_box((at, packet));
            }
            taken
        },
    );
    start.elapsed()
}

/// A player that played `clip` through, and the transport and the frame of its jump back to the
/// note.
fn played(clip: &ClipTimeline) -> (ClipPlayer, Transport, u64) {
    let mut player = ClipPlayer::new(128);
    let transport = rolling();
    let jump = 8 * BEAT;
    for from in (0..jump).step_by(BLOCK as usize) {
        call(&mut player, clip, &transport, from);
    }
    let mut machine = Machine::new(transport);
    let seek = Command::Seek {
        to: Beat::new(NOTE_AT),
        at: Frame::new(jump).into(),
    };
    machine.command(seek, Frame::ZERO).expect("a seek");
    let sought = machine
        .advance(Frame::new(jump))
        .expect("a transport")
        .clone();
    (player, sought, jump)
}

/// The call of the jump that takes longest, of its first `calls`.
fn longest(clip: &ClipTimeline, calls: u64) -> u64 {
    let mut least = vec![Duration::MAX; calls as usize];
    for _ in 0..20 {
        let (mut player, transport, jump) = played(clip);
        for (n, least) in (0..).zip(least.iter_mut()) {
            *least = (*least).min(call(&mut player, clip, &transport, jump + n * BLOCK));
        }
    }
    (0..calls)
        .max_by_key(|&n| least[n as usize])
        .unwrap_or_default()
}

fn chase(c: &mut Criterion) {
    let mut group = c.benchmark_group("chase, longest call");
    group.sample_size(20);
    let cases = [
        ("a common clip", common(), 8),
        ("60 000 events over 16 Groups", many_groups(), 16),
        ("127 tuning programs", tunings(), 40),
    ];
    for (name, clip, calls) in cases {
        let slowest = longest(&clip, calls);
        group.bench_function(format!("{name}, call {slowest}"), |bencher| {
            bencher.iter_custom(|iterations| {
                let mut taken = Duration::ZERO;
                for _ in 0..iterations {
                    let (mut player, transport, jump) = played(&clip);
                    for n in 0..slowest {
                        call(&mut player, &clip, &transport, jump + n * BLOCK);
                    }
                    taken += call(&mut player, &clip, &transport, jump + slowest * BLOCK);
                }
                taken
            });
        });
    }
    group.finish();
}

/// The configuration of the receiver a player reads its chases by.
fn config() -> Config {
    let level = Level2::new().with_recommended_ignores(false);
    Config::new(NonZeroUsize::MIN, Semitones::new(48.0), Capacity::DEFAULT)
        .with_modes(Modes::GeneralMidi(GeneralMidi::Level2(level)))
        .with_nrpn()
}

/// The System Exclusive message `payload` as the receiver reads it.
fn heard(payload: &[u8]) -> universal::Received {
    let payload = sysex7::Payload::try_from(payload).expect("a payload");
    let mut reader = universal::Reader::new(Group::MIN, DeviceId::DEFAULT);
    sysex7::Packets::from_payload(Group::MIN, payload)
        .filter_map(|packet| reader.push(packet))
        .last()
        .expect("a message")
}

/// A receiver with its settings away from where they start: General MIDI 2 System On, every
/// controller and registered parameter of 16 Channels, their pressure and bend, and a
/// Scale/Octave Tuning of them all.
fn set_up() -> Box<Receiver<u32>> {
    let mut receiver = Box::new(Receiver::<u32>::new(Group::MIN, config()));
    if let universal::Received::Message(on) = heard(&[0x7E, 0x7F, 0x09, 0x03]) {
        receiver.receive_universal(on);
    }
    let mut told = |packet: Ump| {
        if let Ok(Message::Midi1ChannelVoice(address, voice)) = packet.decode()
            && let Some(voice) = receiver.translate(address.channel, voice)
        {
            receiver.receive(address.channel, voice, 0, |_| None);
        }
    };
    for channel in 0..16 {
        for controller in 1..120 {
            told(change(0, channel, controller, 1));
        }
        for parameter in 0..=5 {
            told(change(0, channel, 101, 0));
            told(change(0, channel, 100, parameter));
            told(change(0, channel, 6, 3));
        }
        let pressure = U7::new(9).expect("a pressure");
        told(voice(
            0,
            channel,
            channel_voice::Message::ChannelPressure(pressure),
        ));
        let bend = U14::new(123).expect("a bend");
        told(voice(0, channel, channel_voice::Message::PitchBend(bend)));
    }
    // Every Channel, 12 offsets of one byte.
    let mut payload = vec![0x7F, 0x7F, 0x08, 0x08, 0x03, 0x7F, 0x7F];
    payload.extend([0x41; 12]);
    if let universal::Received::Message(tuning) = heard(&payload) {
        receiver.receive_universal(tuning);
    }
    receiver
}

/// Walks `told` towards `source` in calls of 4 096 packets; how long each took and what it
/// wrote.
fn walk(source: &Receiver<u32>, told: &mut Checkpoint) -> Vec<(Duration, usize)> {
    let mut cursor = ChaseCursor::default();
    let mut calls = Vec::new();
    loop {
        let mut written = 0;
        let start = Instant::now();
        let flow = source
            .chase_paced(told, &mut cursor, |packet| {
                black_box(packet);
                written += 1;
                if written == 4_096 {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            })
            .expect("the same room");
        calls.push((start.elapsed(), written));
        if flow.is_continue() {
            return calls;
        }
    }
}

/// The paced calls of a walk: to a source with everything set, over a fresh record; and to a
/// source that was told no System On, over a record that was told one and all of it, so the
/// return to the start goes first.
fn paced(c: &mut Criterion) {
    let set = set_up();
    let fresh = Box::new(Receiver::<u32>::new(Group::MIN, config()));
    let nothing = Box::new(Checkpoint::new(config()));
    let mut had = nothing.clone();
    walk(&set, &mut had);
    let cases = [
        ("every setting", &set, &nothing),
        ("a return to the start first", &fresh, &had),
    ];
    for (name, source, record) in cases {
        let calls = walk(source, &mut record.clone());
        let written: usize = calls.iter().map(|call| call.1).sum();
        let name = format!(
            "a paced walk, {name}, {written} packets in {} calls",
            calls.len()
        );
        c.bench_function(&name, |bencher| {
            bencher.iter_batched(
                || record.clone(),
                |mut told| walk(source, &mut told),
                BatchSize::SmallInput,
            );
        });
    }
}

/// Blocks of playing with no jump: all of the common clip's 8 beats, and as many of a clip with
/// no packet left to send, which is the cost of a call by itself.
fn playing(c: &mut Criterion) {
    let cases = [("a common clip", common()), ("no packet", clip(Vec::new()))];
    for (name, clip) in cases {
        let transport = rolling();
        c.bench_function(&format!("playing 8 beats, {name}"), |bencher| {
            bencher.iter_batched(
                || {
                    let mut player = ClipPlayer::new(128);
                    for from in [0, BLOCK] {
                        call(&mut player, &clip, &transport, from);
                    }
                    player
                },
                |mut player| {
                    for from in (2 * BLOCK..8 * BEAT).step_by(BLOCK as usize) {
                        call(&mut player, &clip, &transport, from);
                    }
                    player
                },
                BatchSize::SmallInput,
            );
        });
    }
}

criterion_group!(benches, chase, paced, playing);
criterion_main!(benches);
