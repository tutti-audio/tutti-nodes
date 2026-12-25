//! The longest [`ClipPlayer::process`] call of a jump back to near the end of a clip that was
//! played through, in blocks of 256 frames to an output that takes 1 024 packets a block: of a
//! common clip (16 Channels with a General MIDI status and no tunings), of 60 000 events over 16
//! Groups, and of 127 tuning programs with every key retuned, whose chase is some 17 000
//! packets.
//!
//! Which call that is is found by timing each call of the jump 20 times and taking the least
//! time of each; the figure is that call's, timed alone.
//!
//! On a 32-thread x86-64 Linux machine that had other work, a call takes about 0.1 ms for the
//! common clip, 0.9 ms for the 16 Groups and 1.9 to 2.4 ms for the tuning programs, against the
//! 5.3 ms a block of 256 frames lasts at 48 kHz. That of the tuning programs is a call that
//! writes the Group's returns and chase, 17 000 packets, and keeps one pass of them, which two
//! calls of the jump do: making the packets takes some 0.7 ms, and telling the tuning dumps
//! apart most of the rest.

use std::hint::black_box;
use std::time::{Duration, Instant};

use criterion::{Criterion, criterion_group, criterion_main};
use tutti_midi_effects::tutti_midi_file::clip::Timeline;
use tutti_midi_effects::tutti_timeline::{Command, Machine, Playback, Transport};
use tutti_midi_effects::{ClipPlayer, ClipTimeline};
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::{MidiChannel, U7, U14, channel_voice};
use tutti_tempo::TempoMap;
use tutti_ump::{Address, Group, Message, Ump, sysex7};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};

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
    player.process(clip, transport, frames, |at, packet| {
        let taken = room > 0;
        if taken {
            room -= 1;
            black_box((at, packet));
        }
        taken
    });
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

criterion_group!(benches, chase);
criterion_main!(benches);
