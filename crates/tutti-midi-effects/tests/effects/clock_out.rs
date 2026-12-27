//! [`ClockOut`]: what each change of a transport sends, and on which frame.

use assert_no_alloc::assert_no_alloc;
use tutti_midi_effects::ClockOut;
use tutti_midi_effects::tutti_timeline::{Command, Machine, StopMode, Transport};
use tutti_midi1::system::{Common, Message as System, RealTime};
use tutti_music::{MeterChange, MeterMap, TimeSignature};
use tutti_tempo::{TempoMap, TempoPoint};
use tutti_ump::{Group, Message, Ump};
use tutti_units::{Beat, Bpm, Frame, Losses, Samples};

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
    render_taking(clock, transports, start, end, block, |_, _| true)
}

/// [`render`] through an output that takes what `takes` says it does; what it refuses is not in
/// what is returned.
fn render_taking(
    clock: &mut ClockOut,
    transports: &[(u64, Transport)],
    start: u64,
    end: u64,
    block: u64,
    mut takes: impl FnMut(u64, Sent) -> bool,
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
                let taken = takes(at.get(), read(packet));
                if taken {
                    out.push((at.get(), read(packet)));
                }
                taken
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
    assert_eq!(clock.counts().unplaced, Losses::refused(1));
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

/// A receiver as MIDI 1.0 has it: it counts Clocks from the place it was pointed at, and the
/// first after a Start or a Continue is that place itself.
#[derive(Default)]
struct Receiver {
    /// The number of the Clock it is on, counted from beat 0.
    clock: i64,
    running: bool,
    first: bool,
}

impl Receiver {
    fn hear(&mut self, sent: Sent) {
        match sent {
            Sent::Stop => self.running = false,
            Sent::Start => (self.clock, self.running, self.first) = (0, true, true),
            Sent::Pointer(midi_beats) => {
                assert!(!self.running, "a pointer while playing");
                self.clock = 6 * i64::from(midi_beats);
            }
            Sent::Continue => (self.running, self.first) = (true, true),
            Sent::Clock if self.running => {
                self.clock += i64::from(!self.first);
                self.first = false;
            }
            Sent::Clock => {}
        }
    }
}

/// Every Clock of `out` from frame `from` on leaves a receiver that heard all of `out` on the
/// song's Clock under `transport`, and there are some.
#[track_caller]
fn follows(out: &[(u64, Sent)], transport: &Transport, from: u64) {
    let mut receiver = Receiver::default();
    let mut heard = 0;
    for &(at, sent) in out {
        receiver.hear(sent);
        if at >= from && sent == Sent::Clock {
            let song = transport.position_at(Frame::new(at)).beat.get() * 24.0;
            assert_eq!(receiver.clock, (song + 1e-3) as i64, "frame {at}: {out:?}");
            heard += 1;
        }
    }
    assert!(heard > 0, "no Clock from {from}: {out:?}");
}

fn stops(out: &[(u64, Sent)]) -> Vec<u64> {
    let stops = out.iter().filter(|sent| sent.1 == Sent::Stop);
    stops.map(|sent| sent.0).collect()
}

/// 120 BPM up to frame `at`, and `bpm` in force from there, both counting from beat 0 on frame 0:
/// the place moves with the tempo.
fn retimed(at: u64, bpm: f64) -> [(u64, Transport); 2] {
    let new = playing(stopped(tempo(bpm), MeterMap::default()), 0, 0.0);
    [(0, from_beat(0.0)), (at, new)]
}

#[test]
fn a_receiver_is_right_a_beat_after_frames_passed_over() {
    let transports = [(0, from_beat(0.0))];
    let mut clock = ClockOut::new(Group::MIN);
    let mut out = render(&mut clock, &transports, 0, 10_240, BLOCK);
    // On to beat 1.67: the lines from 11 are passed over. The next quarter note is beat 2.
    out.extend(render(&mut clock, &transports, 40_000, 100_000, BLOCK));
    assert_eq!(stops(&out), [48_000]);
    follows(&out, &transports[0].1, 48_000);
}

#[test]
fn a_receiver_is_right_a_beat_after_a_tempo_that_moves_the_song_on() {
    let transports = retimed(30_000, 150.0);
    let out = sent(&transports, 100_000);
    assert_eq!(stops(&out).len(), 1, "{out:?}");
    // A beat of 150 BPM is 19 200 frames.
    follows(&out, &transports[1].1, 30_000 + 19_200 + 48);
}

#[test]
fn a_receiver_is_right_a_beat_after_a_tempo_dragged_at_every_block() {
    // Two seconds of a new tempo at every block, from 120 BPM up to 150 and down to 90 and back.
    let mut transports = vec![(0, from_beat(0.0))];
    let blocks = 96_000 / BLOCK;
    for block in 1..=blocks {
        let turn = block as f64 / blocks as f64 * std::f64::consts::TAU;
        let at = 10_240 + block * BLOCK;
        let new = playing(
            stopped(tempo(120.0 + 30.0 * turn.sin()), MeterMap::default()),
            0,
            0.0,
        );
        transports.push((at, new));
    }
    let out = sent(&transports, 200_000);
    let (last, transport) = transports.last().unwrap();
    // No more than one Stop for each quarter note the drag lasts, five and a part at the most.
    let dragged = stops(&out).iter().filter(|&&at| at < *last).count();
    assert!((1..=6).contains(&dragged), "{dragged} stops: {out:?}");
    follows(&out, transport, last + 24_000 + 48);
}

#[test]
fn a_receiver_is_right_a_beat_after_a_clock_the_output_refused() {
    let transports = [(0, from_beat(0.0))];
    let mut clock = ClockOut::new(Group::MIN);
    let out = render_taking(&mut clock, &transports, 0, 80_000, BLOCK, |at, _| {
        at != 10_000
    });
    assert_eq!(clock.counts().refused, Losses::refused(1));
    assert_eq!(stops(&out), [24_000]);
    follows(&out, &transports[0].1, 24_000);
}

#[test]
fn a_refused_stop_of_the_repair_goes_out_once_and_then_the_place() {
    let transports = [(0, from_beat(0.0))];
    let mut clock = ClockOut::new(Group::MIN);
    let mut refused = false;
    let out = render_taking(&mut clock, &transports, 0, 80_000, BLOCK, |at, sent| {
        if sent == Sent::Stop && !refused {
            refused = true;
            return false;
        }
        at != 10_000
    });
    // Refused on the line at 24 000, it goes out with the next block, and the place with it: the
    // next sixteenth.
    assert_eq!(stops(&out), [24_064], "{out:?}");
    follows(&out, &transports[0].1, 30_000);
}

#[test]
fn a_receiver_that_is_off_is_not_kept_waiting_by_a_move_back() {
    // 150 BPM from frame 46 000 puts the song past beat 2, where a Clock goes out with those before
    // it lost, and 120 BPM from 47 024 puts it back before beat 2: the place is sent on beat 2,
    // not on beat 3.
    let [(_, old), (_, new)] = retimed(46_000, 150.0);
    let transports = [(0, old.clone()), (46_000, new), (47_024, old.clone())];
    let out = sent(&transports, 90_000);
    assert_eq!(stops(&out), [48_000], "{out:?}");
    follows(&out, &old, 48_000);
}

#[test]
fn a_move_back_of_half_a_beat_is_waited_out() {
    // At frame 96 000, beat 4 at 120 BPM, 105 BPM puts the song on beat 3.5.
    let transports = retimed(96_000, 105.0);
    let out = sent(&transports, 160_000);
    assert_eq!(stops(&out), [] as [u64; 0]);
    follows(&out, &transports[1].1, 96_000);
}

#[test]
fn a_move_back_of_three_beats_points_the_receivers_on_the_next_quarter_note() {
    // At frame 96 000, 30 BPM puts the song on beat 1: the next line is on it.
    let transports = retimed(96_000, 30.0);
    let out = sent(&transports, 250_000);
    assert_eq!(stops(&out), [96_000], "{out:?}");
    follows(&out, &transports[1].1, 96_000);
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
    assert_eq!(clock.counts().refused, Losses::refused(1));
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

/// At 1875 beats a minute and 48 kHz a Timing Clock is 64 frames, the fastest the room of
/// [`ClockOut::max_output`] is for: a window of that tempo fits it, its start included.
#[test]
fn a_window_at_1875_beats_a_minute_fits_the_output_room() {
    let fast = playing(stopped(tempo(1875.0), MeterMap::default()), 0, 0.0);
    let out = render(
        &mut ClockOut::new(Group::MIN),
        &[(0, fast)],
        0,
        6_400,
        6_400,
    );
    assert_eq!(out.iter().filter(|sent| sent.1 == Sent::Clock).count(), 100);
    assert!(
        out.len() <= ClockOut::max_output(Samples::new(6_400)),
        "{}",
        out.len()
    );
}
