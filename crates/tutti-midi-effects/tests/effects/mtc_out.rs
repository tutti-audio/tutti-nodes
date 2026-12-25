//! [`MtcOut`]: what each change of a transport sends, and on which frame.

use assert_no_alloc::assert_no_alloc;
use tutti_midi_effects::MtcOut;
use tutti_midi_effects::tutti_timeline::{Command, Machine, StopMode, Transport};
use tutti_midi_effects::tutti_universal_sysex::mtc::{Labels, Rate, TimeCode};
use tutti_midi1::system::{Common, Message as System};
use tutti_music::MeterMap;
use tutti_ump::{Group, Message, Ump};
use tutti_units::Frame;

use crate::player::*;

/// What a test reads of the output.
#[derive(Clone, Debug, PartialEq)]
enum Sent {
    /// The data byte of a Quarter Frame.
    Quarter(u8),
    /// The bytes of a System Exclusive message between `F0` and `F7`.
    Exclusive(Vec<u8>),
}

/// The NAK to all devices, packet number 0 (M1 p.36).
fn nak() -> Sent {
    Sent::Exclusive(vec![0x7E, 0x7F, 0x7E, 0x00])
}

/// The Full Message of `hr mn sc fr` to all devices (RP-004 p.5).
fn full(hr: u8, mn: u8, sc: u8, fr: u8) -> Sent {
    Sent::Exclusive(vec![0x7F, 0x7F, 0x01, 0x01, hr, mn, sc, fr])
}

/// The hours byte's rate codes (RP-004 p.2).
const R25: u8 = 0b010_0000;
const DROP: u8 = 0b100_0000;

fn read(out: &[(u64, Ump)]) -> Vec<(u64, Sent)> {
    let mut read = Vec::new();
    let mut open = Vec::new();
    for &(at, packet) in out {
        match packet.decode() {
            Ok(Message::System(group, System::Common(Common::QuarterFrame(quarter)))) => {
                assert_eq!(group, Group::MIN);
                assert!(open.is_empty(), "{at}: a Quarter Frame within a message");
                read.push((at, Sent::Quarter(quarter.data().get())));
            }
            Ok(Message::SysEx7(_, part)) => {
                open.extend(part.payload().data().map(|byte| byte.get()));
                if matches!(
                    part.form(),
                    tutti_ump::Form::Complete | tutti_ump::Form::End
                ) {
                    read.push((at, Sent::Exclusive(std::mem::take(&mut open))));
                }
            }
            other => panic!("{other:?}"),
        }
    }
    read
}

fn at(rate: Rate, hours: u8, minutes: u8, seconds: u8, frames: u8) -> TimeCode {
    let labels = Labels {
        hours,
        minutes,
        seconds,
        frames,
    };
    TimeCode::new(rate, labels).unwrap()
}

fn zero(rate: Rate) -> TimeCode {
    at(rate, 0, 0, 0, 0)
}

fn sender(origin: TimeCode) -> MtcOut {
    MtcOut::new(Group::MIN, origin)
}

/// What `mtc` gives under `transport` in the frames of `span`, when the output takes `room`
/// packets.
fn process(
    mtc: &mut MtcOut,
    transport: &Transport,
    span: core::ops::Range<u64>,
    mut room: usize,
) -> Vec<(u64, Ump)> {
    let mut out = Vec::with_capacity(4096);
    let frames = Frame::new(span.start)..Frame::new(span.end);
    assert_no_alloc(|| {
        mtc.process(transport, frames, |at, packet| {
            assert!(span.contains(&at.get()), "{at:?} is out of its block");
            let taken = room > 0;
            if taken {
                room -= 1;
                out.push((at.get(), packet));
            }
            taken
        });
    });
    out
}

/// What `mtc` sends up to `end`, in blocks, each of `transports` in force from its frame.
fn render(mtc: &mut MtcOut, transports: &[(u64, Transport)], end: u64) -> Vec<(u64, Sent)> {
    let mut out = Vec::new();
    let mut from = 0;
    while from < end {
        let change = transports.iter().map(|t| t.0).find(|&at| at > from);
        let to = (from + BLOCK).min(end).min(change.unwrap_or(end));
        let transport = &transports.iter().rev().find(|t| t.0 <= from).unwrap().1;
        out.extend(process(mtc, transport, from..to, usize::MAX));
        from = to;
    }
    assert!(out.is_sorted_by_key(|sent| sent.0), "{out:?}");
    read(&out)
}

fn once(origin: TimeCode, transport: Transport, end: u64) -> Vec<(u64, Sent)> {
    render(&mut sender(origin), &[(0, transport)], end)
}

fn quarters(out: &[(u64, Sent)]) -> Vec<(u64, u8)> {
    out.iter()
        .filter_map(|(at, sent)| match *sent {
            Sent::Quarter(data) => Some((*at, data)),
            Sent::Exclusive(_) => None,
        })
        .collect()
}

fn data(out: &[(u64, Sent)]) -> Vec<u8> {
    quarters(out).into_iter().map(|quarter| quarter.1).collect()
}

fn exclusives(out: &[(u64, Sent)]) -> Vec<(u64, Sent)> {
    out.iter()
        .filter(|sent| matches!(sent.1, Sent::Exclusive(_)))
        .cloned()
        .collect()
}

/// The time the first cycle of `data` states, as `(hours byte, minutes, seconds, frames)`.
fn stated(data: &[u8]) -> (u8, u8, u8, u8) {
    let byte = |piece: usize| {
        assert_eq!(usize::from(data[piece] >> 4), piece, "{data:02x?}");
        assert_eq!(usize::from(data[piece + 1] >> 4), piece + 1, "{data:02x?}");
        (data[piece] & 0xF) | (data[piece + 1] & 0xF) << 4
    };
    (byte(6), byte(4), byte(2), byte(0))
}

/// 120 BPM, playing from beat `from` on frame 0: 24 000 frames a beat.
fn from_beat(from: f64) -> Transport {
    playing(stopped(tempo(120.0), MeterMap::default()), 0, from)
}

/// The transport after `command` on frame `at`.
fn then(before: &Transport, command: Command, at: u64) -> Transport {
    let mut machine = Machine::new(before.clone());
    machine.command(command, Frame::ZERO).unwrap();
    machine.advance(Frame::new(at)).unwrap().clone()
}

fn stop(mode: StopMode, at: u64) -> Command {
    Command::Stop {
        mode,
        at: Frame::new(at).into(),
    }
}

fn seek(to: f64, at: u64) -> Command {
    Command::Seek {
        to: tutti_units::Beat::new(to),
        at: Frame::new(at).into(),
    }
}

/// RP-004 p.4, the worked example: 01:37:52:16 at 30 non-drop is F1 00, 11, 24, 33, 45, 52,
/// 61, 76.
#[test]
fn the_worked_example_of_the_specification_goes_out_as_it_gives_it() {
    let out = once(at(Rate::Fps30, 1, 37, 52, 16), from_beat(0.0), 3_200);
    assert_eq!(data(&out), [0x00, 0x11, 0x24, 0x33, 0x45, 0x52, 0x61, 0x76]);
    let frames: Vec<u64> = quarters(&out).iter().map(|quarter| quarter.0).collect();
    assert_eq!(frames, [0, 400, 800, 1_200, 1_600, 2_000, 2_400, 2_800]);
    // 0x61: rate code 3 over hour 1.
    assert_eq!(out[0], (0, full(0x61, 37, 52, 16)));
}

#[test]
fn a_quarter_frame_goes_on_the_first_frame_at_or_after_its_time() {
    // A quarter frame of 29.97 is 400.4 frames at 48 kHz.
    let out = once(zero(Rate::Fps30DropFrame), from_beat(0.0), 2_100);
    let frames: Vec<u64> = quarters(&out).iter().map(|quarter| quarter.0).collect();
    assert_eq!(frames, [0, 401, 801, 1_202, 1_602, 2_002]);
}

/// 25 frames: 1 920 frames of audio a frame, and beat 0.1 is frame 1.25 of the time code.
#[test]
fn a_cycle_starts_an_even_number_of_frames_from_zero() {
    let out = once(zero(Rate::Fps25), from_beat(0.1), 8_000);
    assert_eq!(out[0], (0, full(R25, 0, 0, 1)));
    // Frame 2 starts 1 440 frames on.
    assert_eq!(quarters(&out)[0], (1_440, 0x02));
    assert_eq!(stated(&data(&out)[..]).3, 2);
}

/// Drop frame skips frames 0 and 1 of each minute but every tenth.
#[test]
fn drop_frame_labels_skip_two_at_a_minute_and_none_at_a_tenth() {
    for (minutes, after) in [(0, (DROP, 1, 0, 2)), (9, (DROP, 10, 0, 0))] {
        let origin = at(Rate::Fps30DropFrame, 0, minutes, 59, 28);
        let out = data(&once(origin, from_beat(0.0), 6_500));
        assert_eq!(stated(&out[..8]), (DROP, minutes, 59, 28));
        assert_eq!(stated(&out[8..]), after);
    }
}

/// A day of drop frame is 2 589 408 frames: frame 2 589 408 is 00:00:00:00 again.
#[test]
fn time_wraps_at_24_hours_without_a_locate() {
    let origin = at(Rate::Fps30DropFrame, 23, 59, 59, 28);
    let out = once(origin, from_beat(0.0), 6_500);
    assert_eq!(stated(&data(&out)[8..]), (DROP, 0, 0, 0));
    assert_eq!(exclusives(&out).len(), 1);
    // The same, reached by a seek: 2 589 408 frames after zero, at 120 BPM.
    let beats = 2_589_408.0 * 1_001.0 / 30_000.0 * 2.0;
    let out = once(zero(Rate::Fps30DropFrame), from_beat(beats + 1e-9), 100);
    assert_eq!(out[0], (0, full(DROP, 0, 0, 0)));
}

#[test]
fn nothing_goes_before_zero_and_quarter_frames_begin_there() {
    let out = once(zero(Rate::Fps25), from_beat(-1.0), 25_000);
    assert_eq!(out[0], (24_000, Sent::Quarter(0x00)));
    assert_eq!(exclusives(&out), []);
}

#[test]
fn a_stop_cuts_the_cycle_and_sends_a_nak() {
    let rolling = from_beat(0.0);
    let paused = then(&rolling, stop(StopMode::Pause, 1_000), 1_000);
    let mut mtc = sender(zero(Rate::Fps25));
    let out = render(&mut mtc, &[(0, rolling), (1_000, paused.clone())], 20_000);
    assert_eq!(
        out,
        [
            (0, full(R25, 0, 0, 0)),
            (0, Sent::Quarter(0x00)),
            (480, Sent::Quarter(0x10)),
            (960, Sent::Quarter(0x20)),
            (1_000, nak()),
        ]
    );
    assert!(mtc.is_idle(&paused));
}

#[test]
fn a_stop_that_moves_the_position_sends_a_full_message_after_the_nak() {
    let rolling = from_beat(2.0);
    let stopped = then(&rolling, stop(StopMode::Stop, 3_000), 3_000);
    let out = render(
        &mut sender(zero(Rate::Fps25)),
        &[(0, rolling), (3_000, stopped)],
        4_000,
    );
    assert_eq!(
        exclusives(&out),
        [
            (0, full(R25, 0, 1, 0)),
            (3_000, nak()),
            (3_000, full(R25, 0, 0, 0)),
        ]
    );
}

/// Receivers left at a position by a pause are not told of it again at play.
#[test]
fn play_after_a_pause_goes_on_without_a_full_message() {
    let rolling = from_beat(0.0);
    let paused = then(&rolling, stop(StopMode::Pause, 4_800), 4_800);
    let resumed = playing(
        paused.clone(),
        9_600,
        paused.position_at(Frame::ZERO).beat.get(),
    );
    let out = render(
        &mut sender(zero(Rate::Fps25)),
        &[(0, rolling), (4_800, paused), (9_600, resumed)],
        14_000,
    );
    assert_eq!(exclusives(&out), [(0, full(R25, 0, 0, 0)), (4_800, nak())]);
    // Beat 0.2 is frame 2.5: the next cycle starts at frame 4, 2 880 frames on.
    let after: Vec<(u64, u8)> = quarters(&out)
        .into_iter()
        .filter(|quarter| quarter.0 >= 9_600)
        .collect();
    assert_eq!(after[0], (12_480, 0x04));
}

#[test]
fn a_seek_while_stopped_sends_one_full_message_and_nothing_else_goes() {
    let still = stopped(tempo(120.0), MeterMap::default());
    let sought = then(&still, seek(4.0, 1_000), 1_000);
    let mut machine = Machine::new(still.clone());
    machine.command(seek(4.0, 90_000), Frame::ZERO).unwrap();
    let queued = machine.transport().clone();
    let out = render(
        &mut sender(zero(Rate::Fps25)),
        &[(0, still), (500, queued), (1_000, sought)],
        5_000,
    );
    assert_eq!(out, [(1_000, full(R25, 0, 2, 0))]);
}

#[test]
fn a_seek_and_a_play_together_send_one_full_message() {
    let still = stopped(tempo(120.0), MeterMap::default());
    let mut mtc = sender(zero(Rate::Fps25));
    assert_eq!(render(&mut mtc, &[(0, still.clone())], 256), []);
    let sought = then(&still, seek(4.0, 256), 256);
    let out = read(&process(
        &mut mtc,
        &playing(sought, 256, 4.0),
        256..2_000,
        usize::MAX,
    ));
    assert_eq!(exclusives(&out), [(256, full(R25, 0, 2, 0))]);
    // Beat 4 is frame 50.
    assert_eq!(quarters(&out)[0], (256, 0x00));
}

#[test]
fn a_loop_wrap_sends_a_full_message_and_starts_a_cycle_anew() {
    // A loop of beats 0 to 0.21 wraps at frame 5 040, part way through its second cycle.
    let out = once(zero(Rate::Fps25), looped(from_beat(0.0), 0.0, 0.21), 9_000);
    assert_eq!(
        exclusives(&out),
        [(0, full(R25, 0, 0, 0)), (5_040, full(R25, 0, 0, 0))]
    );
    let after: Vec<(u64, u8)> = quarters(&out)
        .into_iter()
        .filter(|quarter| quarter.0 >= 3_840)
        .take(4)
        .collect();
    assert_eq!(
        after,
        [(3_840, 0x02), (4_320, 0x10), (4_800, 0x20), (5_040, 0x00)]
    );
}

/// A transport playing from beat 2 on frame 48 000 at `bpm`: what a tempo map that takes over
/// on that frame makes of one that played from beat 0 at 120 BPM. The position was 1 s.
fn mapped(bpm: f64) -> Transport {
    playing(stopped(tempo(bpm), MeterMap::default()), 48_000, 2.0)
}

/// What goes from frame 48 000, where the map of `bpm` takes over.
fn after_a_new_map(bpm: f64) -> Vec<(u64, Sent)> {
    let out = render(
        &mut sender(zero(Rate::Fps25)),
        &[(0, from_beat(0.0)), (48_000, mapped(bpm))],
        56_000,
    );
    out.into_iter().filter(|sent| sent.0 >= 48_000).collect()
}

#[test]
fn a_new_map_that_moves_the_time_past_a_frame_is_a_locate() {
    // 120 / 111 s is two frames past 1 s.
    let out = after_a_new_map(111.0);
    assert_eq!(exclusives(&out), [(48_000, full(R25, 0, 1, 2))]);
}

#[test]
fn a_new_map_within_a_frame_shifts_the_quarter_frames() {
    // Half a frame later: 120 / 1.02 BPM puts beat 2 at 1.02 s, so the time is 25.5 frames.
    let out = after_a_new_map(120.0 / 1.02);
    assert_eq!(exclusives(&out), []);
    // Quarter frames 100 and 101 are passed and go at once, in order, and 102 is due.
    assert_eq!(
        quarters(&out)[..4],
        [
            (48_000, 0x40),
            (48_000, 0x50),
            (48_000, 0x60),
            (48_480, 0x72)
        ]
    );
    // Half a frame earlier: the time is 24.5 frames, and 100 goes only once it is reached.
    let out = after_a_new_map(120.0 / 0.98);
    assert_eq!(exclusives(&out), []);
    let first: Vec<(u64, u8)> = quarters(&out).into_iter().take(2).collect();
    assert_eq!(first[0].0, 48_960);
    assert_eq!(first[0].1 >> 4, 4);
}

#[test]
fn a_refused_full_message_goes_later_and_the_quarter_frames_wait_behind_it() {
    let rolling = from_beat(0.0);
    let mut mtc = sender(zero(Rate::Fps25));
    let mut out = process(&mut mtc, &rolling, 0..512, 0);
    assert_eq!(out, []);
    out.extend(process(&mut mtc, &rolling, 512..1_024, 1));
    out.extend(process(&mut mtc, &rolling, 1_024..1_536, 0));
    out.extend(process(&mut mtc, &rolling, 1_536..8_000, usize::MAX));
    let out = read(&out);
    assert_eq!(out[0], (1_536, full(R25, 0, 0, 0)));
    // Frame 2 starts at 3 840.
    assert_eq!(out[1], (3_840, Sent::Quarter(0x02)));
    assert_eq!(mtc.counts().refused, 3);
}

#[test]
fn a_refused_quarter_frame_is_dropped() {
    let rolling = from_beat(0.0);
    let mut mtc = sender(zero(Rate::Fps25));
    let mut out = process(&mut mtc, &rolling, 0..256, 3);
    out.extend(process(&mut mtc, &rolling, 256..512, 0));
    out.extend(process(&mut mtc, &rolling, 512..1_000, usize::MAX));
    assert_eq!(data(&read(&out)), [0x00, 0x20]);
    assert_eq!(mtc.counts().refused, 1);
}

#[test]
fn of_full_messages_not_begun_only_the_newest_goes() {
    let still = stopped(tempo(120.0), MeterMap::default());
    let first = then(&still, seek(4.0, 256), 256);
    let second = then(&first, seek(8.0, 512), 512);
    let mut mtc = sender(zero(Rate::Fps25));
    process(&mut mtc, &still, 0..256, usize::MAX);
    assert_eq!(process(&mut mtc, &first, 256..512, 0), []);
    assert_eq!(process(&mut mtc, &second, 512..768, 0), []);
    assert!(!mtc.is_idle(&second));
    let out = read(&process(&mut mtc, &second, 768..1_024, usize::MAX));
    assert_eq!(out, [(768, full(R25, 0, 4, 0))]);
    assert!(mtc.is_idle(&second));
}

/// A System Exclusive message is not left open: its second packet goes before anything else.
#[test]
fn a_full_message_half_sent_is_finished_first() {
    let still = stopped(tempo(120.0), MeterMap::default());
    let first = then(&still, seek(4.0, 256), 256);
    let second = then(&first, seek(8.0, 512), 512);
    let mut mtc = sender(zero(Rate::Fps25));
    process(&mut mtc, &still, 0..256, usize::MAX);
    let mut out = process(&mut mtc, &first, 256..512, 1);
    assert!(!mtc.is_idle(&first));
    out.extend(process(&mut mtc, &second, 512..768, usize::MAX));
    assert_eq!(
        read(&out),
        [(512, full(R25, 0, 2, 0)), (512, full(R25, 0, 4, 0))]
    );
}

#[test]
fn a_refused_nak_goes_later_and_the_sender_is_not_idle() {
    let rolling = from_beat(0.0);
    let paused = then(&rolling, stop(StopMode::Pause, 1_000), 1_000);
    let mut mtc = sender(zero(Rate::Fps25));
    process(&mut mtc, &rolling, 0..1_000, usize::MAX);
    assert_eq!(process(&mut mtc, &paused, 1_000..1_256, 0), []);
    assert!(!mtc.is_idle(&paused));
    let out = read(&process(&mut mtc, &paused, 1_256..1_512, usize::MAX));
    assert_eq!(out, [(1_256, nak())]);
    assert!(mtc.is_idle(&paused));
}

/// What `mtc` sends if its receiver goes away now.
fn final_messages(mtc: &MtcOut) -> Vec<Sent> {
    let mut out = Vec::new();
    mtc.final_messages(|packet| out.push((0, packet)));
    read(&out).into_iter().map(|sent| sent.1).collect()
}

#[test]
fn a_final_call_sends_a_nak_only_while_time_runs() {
    let rolling = from_beat(0.0);
    let mut mtc = sender(zero(Rate::Fps25));
    assert_eq!(final_messages(&mtc), []);
    // The Full Message alone does not set time running.
    process(&mut mtc, &rolling, 0..256, 2);
    assert_eq!(final_messages(&mtc), []);
    process(&mut mtc, &rolling, 256..1_000, usize::MAX);
    assert_eq!(final_messages(&mtc), [nak()]);
    let paused = then(&rolling, stop(StopMode::Pause, 1_000), 1_000);
    process(&mut mtc, &paused, 1_000..1_256, 0);
    assert_eq!(final_messages(&mtc), [nak()]);
    process(&mut mtc, &paused, 1_256..1_512, usize::MAX);
    assert_eq!(final_messages(&mtc), []);
}

#[test]
fn a_final_call_finishes_a_full_message_part_way_sent() {
    let rolling = from_beat(0.0);
    let mut mtc = sender(zero(Rate::Fps25));
    let mut out = process(&mut mtc, &rolling, 0..256, 1);
    mtc.final_messages(|packet| out.push((0, packet)));
    assert_eq!(read(&out), [(0, full(R25, 0, 0, 0))]);
}

/// A seek is a locate however near it goes: this one is a quarter of a time code frame on.
#[test]
fn a_seek_while_playing_sends_a_full_message_and_starts_a_cycle_anew() {
    let rolling = from_beat(0.0);
    let sought = then(&rolling, seek(0.21, 5_040), 5_040);
    let out = render(
        &mut sender(zero(Rate::Fps25)),
        &[(0, rolling), (5_040, sought)],
        8_000,
    );
    assert_eq!(
        exclusives(&out),
        [(0, full(R25, 0, 0, 0)), (5_040, full(R25, 0, 0, 2))]
    );
    // Beat 0.21 is frame 2.625: frame 4 starts 2 640 frames on.
    let after: Vec<(u64, u8)> = quarters(&out)
        .into_iter()
        .filter(|quarter| quarter.0 >= 5_040)
        .take(1)
        .collect();
    assert_eq!(after, [(7_680, 0x04)]);
}

#[test]
fn a_halt_stops_and_the_next_play_says_where_it_is_anew() {
    let rolling = from_beat(0.0);
    let mut mtc = sender(zero(Rate::Fps25));
    process(&mut mtc, &rolling, 0..1_000, usize::MAX);
    let mut out = Vec::new();
    mtc.halt(Frame::new(1_000), |at, packet| {
        out.push((at.get(), packet));
        true
    });
    assert_eq!(read(&out), [(1_000, nak())]);
    // Played again from where the receivers were last told of, it is said again.
    let again = playing(stopped(tempo(120.0), MeterMap::default()), 24_000, 0.0);
    let out = read(&process(&mut mtc, &again, 24_000..25_000, usize::MAX));
    assert_eq!(out[0], (24_000, full(R25, 0, 0, 0)));
}
