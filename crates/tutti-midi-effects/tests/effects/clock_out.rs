//! [`ClockOut`]: what each change of a transport sends, and on which frame.

use assert_no_alloc::assert_no_alloc;
use tutti_midi_effects::ClockOut;
use tutti_midi_effects::tutti_timeline::{Command, Machine, StopMode, Transport};
use tutti_midi1::system::{Common, Message as System, RealTime};
use tutti_music::{MeterChange, MeterMap, TimeSignature};
use tutti_tempo::{TempoMap, TempoPoint};
use tutti_ump::{Group, Message, Ump};
use tutti_units::{Beat, Bpm, Frame};

use crate::player::*;

/// A message as a test writes it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Sent {
    Clock,
    Start,
    Continue,
    Stop,
    Pointer(u16),
}

fn read(packet: Ump) -> Sent {
    let Ok(Message::System(group, message)) = packet.decode() else {
        panic!("not a System message: {packet:?}");
    };
    assert_eq!(group, Group::MIN);
    match message {
        System::RealTime(RealTime::TimingClock) => Sent::Clock,
        System::RealTime(RealTime::Start) => Sent::Start,
        System::RealTime(RealTime::Continue) => Sent::Continue,
        System::RealTime(RealTime::Stop) => Sent::Stop,
        System::Common(Common::SongPositionPointer(p)) => Sent::Pointer(p.get()),
        other => panic!("{other:?}"),
    }
}

/// What `clock` sends up to `end`, in blocks of `block`, each of `transports` in force from the
/// first block at or after its frame.
fn render(
    clock: &mut ClockOut,
    transports: &[(u64, Transport)],
    start: u64,
    end: u64,
    block: u64,
) -> Vec<(u64, Sent)> {
    let mut out = Vec::with_capacity(4096);
    let mut from = start;
    while from < end {
        // A block ends where the next transport starts, as a graph's does at a command.
        let change = transports.iter().map(|t| t.0).find(|&at| at > from);
        let to = (from + block).min(end).min(change.unwrap_or(end));
        let transport = &transports.iter().rev().find(|t| t.0 <= from).unwrap().1;
        assert_no_alloc(|| {
            clock.process(transport, Frame::new(from)..Frame::new(to), |at, packet| {
                assert!((from..to).contains(&at.get()), "{at:?} is out of its block");
                out.push((at.get(), read(packet)));
                true
            });
        });
        from = to;
    }
    assert!(out.is_sorted_by_key(|sent| sent.0), "{out:?}");
    out
}

fn sent(transports: &[(u64, Transport)], end: u64) -> Vec<(u64, Sent)> {
    render(&mut ClockOut::new(Group::MIN), transports, 0, end, BLOCK)
}

fn once(transport: Transport, end: u64) -> Vec<(u64, Sent)> {
    sent(&[(0, transport)], end)
}

/// 120 BPM, playing from beat `from` on frame 0: a Clock every 1 000 frames.
fn from_beat(from: f64) -> Transport {
    playing(stopped(tempo(120.0), MeterMap::default()), 0, from)
}

fn clock_frames(out: &[(u64, Sent)]) -> Vec<u64> {
    out.iter()
        .filter(|sent| sent.1 == Sent::Clock)
        .map(|sent| sent.0)
        .collect()
}

#[test]
fn clocks_fall_on_the_frames_of_each_24th_under_a_tempo_ramp() {
    // From 120 to 240 BPM over four beats, the tempo going up evenly in time: 2 beats a second
    // to 4, so the four beats take 4 / 3 s and the beat at time t is 2 t + 0.75 t^2.
    let map = TempoMap::new([
        TempoPoint::ramp_time(Beat::ZERO, Bpm::new(120.0).unwrap()),
        TempoPoint::step(Beat::new(4.0), Bpm::new(240.0).unwrap()),
    ])
    .unwrap();
    let transport = playing(stopped(map, MeterMap::default()), 0, 0.0);
    let expected: Vec<u64> = (0..96)
        .map(|k| {
            let beat = f64::from(k) / 24.0;
            let seconds = (-2.0 + (4.0 + 3.0 * beat).sqrt()) / 1.5;
            // The first frame at or after it, and the first Clock 1 ms after the Start.
            ((seconds * 48_000.0 - 1e-6).ceil() as u64).max(48)
        })
        .collect();
    for block in [1, 97, 256, 512] {
        let out = render(
            &mut ClockOut::new(Group::MIN),
            &[(0, transport.clone())],
            0,
            64_000,
            block,
        );
        assert_eq!(out[0], (0, Sent::Start), "block {block}");
        assert_eq!(clock_frames(&out), expected, "block {block}");
    }
}

#[test]
fn a_play_from_a_sixteenth_sends_its_pointer_and_continue() {
    let out = once(from_beat(2.0), 2_001);
    assert_eq!(
        out,
        [
            (0, Sent::Pointer(8)),
            (0, Sent::Continue),
            (48, Sent::Clock),
            (1_000, Sent::Clock),
            (2_000, Sent::Clock),
        ]
    );
}

#[test]
fn a_play_from_beat_0_is_a_start() {
    let out = once(from_beat(0.0), 1_001);
    assert_eq!(
        out,
        [(0, Sent::Start), (48, Sent::Clock), (1_000, Sent::Clock)]
    );
}

#[test]
fn a_play_between_sixteenths_points_at_the_next_and_clocks_from_there() {
    // Beat 1.1: the next sixteenth is 5, at beat 1.25, 3 600 frames on.
    let out = once(from_beat(1.1), 4_601);
    assert_eq!(
        out,
        [
            (0, Sent::Pointer(5)),
            (0, Sent::Continue),
            (3_600, Sent::Clock),
            (4_600, Sent::Clock),
        ]
    );
}

#[test]
fn a_play_before_beat_0_starts_at_once_and_clocks_from_beat_0() {
    let out = once(from_beat(-1.0), 25_001);
    assert_eq!(
        out,
        [
            (0, Sent::Start),
            (24_000, Sent::Clock),
            (25_000, Sent::Clock)
        ]
    );
}

#[test]
fn a_position_past_the_last_pointer_is_counted_and_sends_nothing() {
    let mut clock = ClockOut::new(Group::MIN);
    let out = render(&mut clock, &[(0, from_beat(4_096.0))], 0, 48_000, BLOCK);
    assert_eq!(out, []);
    assert_eq!(clock.counts().unplaced, 1);
    // The last pointer itself is sent.
    let out = once(from_beat(4_095.75), 100);
    assert_eq!(out[0], (0, Sent::Pointer(16_383)));
}

#[test]
fn a_stop_sends_stop_and_no_clock_and_a_play_goes_on() {
    let mut machine = Machine::new(rolling());
    machine
        .command(
            Command::Stop {
                mode: StopMode::Pause,
                at: Frame::new(30_000).into(),
            },
            Frame::ZERO,
        )
        .unwrap();
    let paused = machine.advance(Frame::new(30_000)).unwrap().clone();
    machine
        .command(
            Command::Play {
                at: Frame::new(60_000).into(),
            },
            Frame::new(30_000),
        )
        .unwrap();
    let again = machine.advance(Frame::new(60_000)).unwrap().clone();
    let transports = [(0, rolling()), (30_000, paused.clone()), (60_000, again)];
    let out = sent(&transports, 60_001);
    let stop = out.iter().position(|s| s.1 == Sent::Stop).unwrap();
    assert_eq!(out[stop - 1], (29_000, Sent::Clock));
    // The pause is on beat 1.25, sixteenth 5.
    assert_eq!(
        out[stop..],
        [
            (30_000, Sent::Stop),
            (60_000, Sent::Pointer(5)),
            (60_000, Sent::Continue),
        ]
    );
    let mut clock = ClockOut::new(Group::MIN);
    render(&mut clock, &transports[..2], 0, 31_000, BLOCK);
    assert!(clock.is_idle(&paused));
    assert!(!clock.is_idle(&rolling()));
}

#[test]
fn a_seek_sends_stop_the_pointer_and_continue_on_its_frame() {
    let mut machine = Machine::new(rolling());
    machine
        .command(
            Command::Seek {
                to: Beat::new(10.5),
                at: Frame::new(30_000).into(),
            },
            Frame::ZERO,
        )
        .unwrap();
    let after = machine.advance(Frame::new(30_000)).unwrap().clone();
    let out = sent(&[(0, rolling()), (30_000, after)], 31_001);
    let stop = out.iter().position(|s| s.1 == Sent::Stop).unwrap();
    assert_eq!(
        out[stop..],
        [
            (30_000, Sent::Stop),
            (30_000, Sent::Pointer(42)),
            (30_000, Sent::Continue),
            (30_048, Sent::Clock),
            (31_000, Sent::Clock),
        ]
    );
}

#[test]
fn a_loop_wrap_sends_stop_and_locates_inside_the_block() {
    // Beats 1 to 1.5, from beat 1: a wrap every 12 000 frames, inside a block of 256.
    let transport = looped(from_beat(1.0), 1.0, 1.5);
    let out = once(transport, 13_001);
    let stop = out.iter().position(|s| s.1 == Sent::Stop).unwrap();
    assert_eq!(out[stop - 1], (11_000, Sent::Clock));
    assert_eq!(
        out[stop..],
        [
            (12_000, Sent::Stop),
            (12_000, Sent::Pointer(4)),
            (12_000, Sent::Continue),
            (12_048, Sent::Clock),
            (13_000, Sent::Clock),
        ]
    );
    // Half a beat is twelve Clocks, then two of the next lap.
    assert_eq!(clock_frames(&out).len(), 14);
}

#[test]
fn a_loop_back_to_beat_0_sends_stop_and_start() {
    let out = once(looped(from_beat(0.0), 0.0, 0.5), 12_100);
    let stop = out.iter().position(|s| s.1 == Sent::Stop).unwrap();
    assert_eq!(
        out[stop..],
        [
            (12_000, Sent::Stop),
            (12_000, Sent::Start),
            (12_048, Sent::Clock)
        ]
    );
}

#[test]
fn a_refused_stop_is_sent_again_before_anything_else() {
    let mut clock = ClockOut::new(Group::MIN);
    render(&mut clock, &[(0, rolling())], 0, 512, BLOCK);
    let halted = stopped(tempo(120.0), MeterMap::default());
    clock.process(&halted, Frame::new(512)..Frame::new(768), |_, _| false);
    assert_eq!(clock.counts().refused, 1);
    assert!(!clock.is_idle(&halted));
    let out = render(&mut clock, &[(0, halted.clone())], 768, 1_024, BLOCK);
    assert_eq!(out, [(768, Sent::Stop)]);
    assert!(clock.is_idle(&halted));
}

#[test]
fn a_meter_change_between_two_clocks_leaves_them_on_the_24ths_of_the_song() {
    let signature = |beats| TimeSignature::from_numbers(beats, 4).unwrap();
    // A 64th note in: a Clock and a half.
    let meter = MeterMap::new([
        MeterChange::new(Beat::ZERO, signature(4)),
        MeterChange::new(Beat::new(0.0625), signature(3)),
    ])
    .unwrap();
    let transport = playing(stopped(tempo(120.0), meter), 0, 0.0);
    let mut clock = ClockOut::new(Group::MIN);
    let mut frames = Vec::with_capacity(16);
    clock.process(&transport, Frame::ZERO..Frame::new(5_001), |at, packet| {
        if read(packet) == Sent::Clock {
            frames.push(at.get());
        }
        true
    });
    assert_eq!(frames, [48, 1_000, 2_000, 3_000, 4_000, 5_000]);
}

#[test]
fn every_wrap_inside_a_block_locates() {
    // A loop of 750 frames from beat 0 and one block of eight laps: more wraps than one listing
    // of a transport's jumps holds. Each lap has its Start and the Clock 1 ms after it.
    let transport = looped(from_beat(0.0), 0.0, 1.0 / 32.0);
    let out = render(
        &mut ClockOut::new(Group::MIN),
        &[(0, transport)],
        0,
        6_000,
        6_000,
    );
    let mut want = vec![(0, Sent::Start), (48, Sent::Clock)];
    for wrap in (1..8).map(|lap| 750 * lap) {
        want.extend([
            (wrap, Sent::Stop),
            (wrap, Sent::Start),
            (wrap + 48, Sent::Clock),
        ]);
    }
    assert_eq!(out, want);
}

#[test]
fn a_clock_has_a_final_stop_only_while_its_receivers_are_told_to_play() {
    let stop = Some(Message::System(Group::MIN, System::RealTime(RealTime::Stop)).into());
    let mut clock = ClockOut::new(Group::MIN);
    assert_eq!(clock.final_stop(), None);
    render(&mut clock, &[(0, rolling())], 0, 512, BLOCK);
    assert_eq!(clock.final_stop(), stop);
    // A Stop the output refused is still to be told.
    let halted = stopped(tempo(120.0), MeterMap::default());
    clock.process(&halted, Frame::new(512)..Frame::new(768), |_, _| false);
    assert_eq!(clock.final_stop(), stop);
    render(&mut clock, &[(0, halted)], 768, 1_024, BLOCK);
    assert_eq!(clock.final_stop(), None);
}
