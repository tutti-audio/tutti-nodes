//! [`MidiDelay`].

use tutti_midi_effects::tutti_timeline::{Command, Machine, Playback, StopMode, Transport};
use tutti_midi_effects::{DelaySettings, MidiDelay};
use tutti_midi1::{U7, channel_voice};
use tutti_music::MeterMap;
use tutti_tempo::{TempoMap, TempoPoint};
use tutti_ump::{Message, Ump};
use tutti_units::{Beat, Bpm, Frame, Losses, Normalized};

use crate::common::{channel, control, note, off, on};
use crate::player::*;

fn delay(repeats: u8, decay: f64, capacity: usize) -> MidiDelay {
    let mut delay = MidiDelay::new(8, capacity);
    delay.set_settings(DelaySettings {
        repeats,
        decay: Normalized::clamped(decay),
    });
    delay
}

fn strike(key: u8, velocity: u8) -> Ump {
    Ump::from(Message::midi1(
        channel(0),
        channel_voice::Message::note_on(note(key), U7::new(velocity).unwrap()),
    ))
}

fn velocities(out: &Out) -> Vec<u8> {
    out.iter()
        .filter_map(|&(_, p)| match p.decode() {
            Ok(Message::Midi1ChannelVoice(_, channel_voice::Message::NoteOn { velocity, .. })) => {
                Some(velocity.get())
            }
            _ => None,
        })
        .collect()
}

#[test]
fn echoes_come_at_the_interval_weaker_each_time_with_the_notes_gate() {
    let mut delay = delay(3, 0.5, 64);
    let events = [(100, strike(60, 80)), (250, off(60))];
    let out = render(&mut delay, &Timing::Seconds(0.01), &events, 3_000);
    assert_eq!(ons(&out), [(100, 60), (580, 60), (1_060, 60), (1_540, 60)]);
    assert_eq!(offs(&out), [(250, 60), (730, 60), (1_210, 60), (1_690, 60)]);
    assert_eq!(velocities(&out), [80, 40, 20, 10]);
    no_stuck_note(&out);
    assert!(delay.is_idle());
}

#[test]
fn a_midi1_echo_never_becomes_velocity_0() {
    let mut delay = delay(4, 0.1, 64);
    let out = render(
        &mut delay,
        &Timing::Seconds(0.01),
        &[(0, strike(60, 20)), (10, off(60))],
        3_000,
    );
    assert_eq!(velocities(&out), [20, 2, 1, 1, 1]);
}

#[test]
fn a_note_still_down_is_not_idle_and_its_echoes_end_after_it() {
    let mut delay = delay(1, 1.0, 64);
    let timing = Timing::Seconds(0.01);
    let out = render(&mut delay, &timing, &[(0, on(60))], 3_000);
    assert_eq!(ons(&out), [(0, 60), (480, 60)]);
    assert_eq!(offs(&out), []);
    assert!(!delay.is_idle());
}

#[test]
fn a_note_off_keeps_the_interval_its_note_on_had() {
    let mut delay = delay(2, 1.0, 64);
    let mut out = render(&mut delay, &Timing::Seconds(0.01), &[(0, on(60))], 100);
    delay.set_settings(DelaySettings {
        repeats: 0,
        decay: Normalized::MAX,
    });
    // The off arrives with another interval and count in force: its echoes keep the old ones.
    let timing = Timing::Seconds(0.5);
    let mut rest = Vec::new();
    for start in (100..3_000).step_by(100) {
        let events: &[(u64, Ump)] = if start == 200 { &[(200, off(60))] } else { &[] };
        crate::player::Played::span(&mut delay, &timing, start, start + 100, events, &mut rest);
    }
    out.extend(rest);
    assert_eq!(offs(&out), [(200, 60), (680, 60), (1_160, 60)]);
    no_stuck_note(&out);
}

#[test]
fn a_synced_echo_is_the_beats_later_by_the_tempo_map() {
    let map = TempoMap::new([
        TempoPoint::step(Beat::ZERO, Bpm::new(120.0).unwrap()),
        TempoPoint::step(Beat::new(1.0), Bpm::new(60.0).unwrap()),
    ])
    .unwrap();
    let transport = playing(stopped(map, MeterMap::default()), 0, 0.0);
    let mut delay = delay(2, 1.0, 64);
    let out = render(
        &mut delay,
        &Timing::beats(1.0, transport),
        &[(0, on(60)), (100, off(60))],
        100_000,
    );
    assert_eq!(ons(&out), [(0, 60), (24_000, 60), (72_000, 60)]);
    // The gate is its beats: 100 frames at 120 BPM, 200 at 60.
    assert_eq!(offs(&out), [(100, 60), (24_200, 60), (72_200, 60)]);
}

#[test]
fn a_chord_on_the_frame_of_an_echo_leaves_the_echo_on_it() {
    let map = TempoMap::constant(Bpm::new(120.0).unwrap());
    let transport = playing(stopped(map, MeterMap::default()), 0, 0.0);
    let mut delay = delay(1, 1.0, 64);
    // The echo of 60 is due on frame 24 000, on which two notes start.
    let chord = [
        (24_000, on(64)),
        (24_000, on(67)),
        (24_100, off(64)),
        (24_100, off(67)),
    ];
    let events: Vec<_> = [(0, on(60)), (100, off(60))]
        .into_iter()
        .chain(chord)
        .collect();
    let out = render(&mut delay, &Timing::beats(1.0, transport), &events, 60_000);
    let on_beat: Vec<_> = ons(&out).into_iter().filter(|o| o.0 == 24_000).collect();
    assert_eq!(on_beat, [(24_000, 64), (24_000, 67), (24_000, 60)]);
    no_stuck_note(&out);
}

#[test]
fn a_full_queue_refuses_and_counts() {
    // Room for three echoes: six events.
    let mut full = delay(3, 1.0, 6);
    let events = [(0, on(60)), (1, on(64)), (100, off(60)), (100, off(64))];
    let out = render(&mut full, &Timing::Seconds(0.01), &events, 3_000);
    let echoed = |key| ons(&out).iter().filter(|o| o.1 == key).count() - 1;
    assert_eq!((echoed(60), echoed(64)), (3, 0));
    assert_eq!(full.counts().refused_notes, Losses::refused(3));
    no_stuck_note(&out);
    // Room for two: the third echo of the first note is refused.
    let mut short = delay(3, 1.0, 4);
    let out = render(&mut short, &Timing::Seconds(0.01), &events[..1], 3_000);
    assert_eq!(ons(&out).len(), 3);
    assert_eq!(short.counts().refused_notes, Losses::refused(1));
}

#[test]
fn a_stop_ends_the_echoes_and_a_seek_leaves_no_stuck_note() {
    let at = Frame::new(24_200);
    let after = |command| {
        let mut machine = Machine::new(rolling());
        machine.command(command, Frame::new(0)).unwrap();
        machine.advance(at).unwrap().clone()
    };
    let events = [(0, on(60)), (500, off(60)), (100, on(64))];
    let mut events = events.to_vec();
    events.sort_by_key(|e| e.0);
    let stop = after(Command::Stop {
        at: at.into(),
        mode: StopMode::Pause,
    });
    let mut stopped = delay(3, 1.0, 64);
    let timing = Timing::Beats(1.0, vec![(0, rolling()), (at.get(), stop)]);
    let out = render(&mut stopped, &timing, &events, 100_000);
    // The first echoes sound at 24 000 and 24 100; the stop ends them and nothing follows.
    assert_eq!(ons(&out).len(), 4);
    assert!(offs(&out).iter().all(|o| o.0 <= at.get()));
    assert_eq!(offs(&out).iter().filter(|o| o.0 == at.get()).count(), 2);
    // The key still down ends the input note, and nothing else.
    assert_eq!(offs(&out).len(), 3);
    assert!(stopped.is_idle());

    let seek = after(Command::Seek {
        to: Beat::new(100.0),
        at: at.into(),
    });
    let mut jumped = delay(3, 1.0, 64);
    let timing = Timing::Beats(1.0, vec![(0, rolling()), (at.get(), seek)]);
    let mut events = events.clone();
    events.push((30_000, off(64)));
    // The second key is down 29 900 frames, so its echoes' Note Offs run past 100 000.
    let out = render(&mut jumped, &timing, &events, 150_000);
    assert_eq!(ons(&out).len(), 8);
    no_stuck_note(&out);
}

#[test]
fn all_notes_off_drops_the_echoes_to_come() {
    let mut delay = delay(3, 1.0, 64);
    let events = [(0, on(60)), (600, control(123, 0))];
    let out = render(&mut delay, &Timing::Seconds(0.01), &events, 3_000);
    // The echo at 480 is sounding and ends; those at 960 and 1 440 never start.
    assert_eq!(ons(&out), [(0, 60), (480, 60)]);
    assert_eq!(offs(&out), [(600, 60), (600, 60)]);
    assert!(out.contains(&(600, control(123, 0))));
    no_stuck_note(&out);
    assert!(delay.is_idle());
}

/// Playing on `map` at frame 0, then each `(frame, beat, bpm)` published from that frame: the
/// position goes on from `beat`, which is where the one before it is.
fn retempoed(changes: &[(u64, f64, f64)]) -> Vec<(u64, Transport)> {
    let mut transports = vec![(0, rolling())];
    for &(at, beat, bpm) in changes {
        let next = stopped(tempo(bpm), MeterMap::default());
        transports.push((at, playing(next, at, beat)));
    }
    transports
}

/// Two echoes a beat apart of a note on at `on_at` and off at `off_at`, under `transports`, in
/// blocks of `block`: the frames of the Note Ons and of the Note Offs.
fn synced_in(
    transports: Vec<(u64, Transport)>,
    on_at: u64,
    off_at: u64,
    block: u64,
) -> (Vec<u64>, Vec<u64>) {
    let mut delay = delay(2, 1.0, 64);
    let timing = Timing::Beats(1.0, transports);
    let events = [(on_at, on(60)), (off_at, off(60))];
    let out = render_in(&mut delay, &timing, &events, 120_000, block);
    no_stuck_note(&out);
    assert!(delay.is_idle());
    let frames = |of: Vec<(u64, u8)>| of.into_iter().map(|(at, _)| at).collect();
    (frames(ons(&out)), frames(offs(&out)))
}

fn synced(transports: Vec<(u64, Transport)>, on_at: u64, off_at: u64) -> (Vec<u64>, Vec<u64>) {
    synced_in(transports, on_at, off_at, BLOCK)
}

#[test]
fn a_tempo_published_while_an_echo_waits_moves_it() {
    // 120 BPM, then 240 from frame 13 000. The note is at frame 1 000: half a beat has passed by
    // 13 000, and the other half takes 6 000 frames at 240.
    let got = synced(
        retempoed(&[(13_000, 13_000.0 / 24_000.0, 240.0)]),
        1_000,
        7_000,
    );
    // The gate is a quarter of a beat: 3 000 frames at 240.
    assert_eq!(got.0, [1_000, 19_000, 31_000]);
    assert_eq!(got.1, [7_000, 22_000, 34_000]);
}

#[test]
fn a_note_off_after_the_tempo_changed_keeps_the_beats_of_the_gate() {
    // On at 1 000, off at 16 000: half a beat at 120 and a quarter at 240.
    let got = synced(
        retempoed(&[(13_000, 13_000.0 / 24_000.0, 240.0)]),
        1_000,
        16_000,
    );
    assert_eq!(got.0, [1_000, 19_000, 31_000]);
    assert_eq!(got.1, [16_000, 28_000, 40_000]);
}

#[test]
fn a_tempo_changed_on_the_frame_of_an_echo_keeps_it_and_moves_the_next() {
    let got = synced(
        retempoed(&[(25_000, 25_000.0 / 24_000.0, 240.0)]),
        1_000,
        1_000,
    );
    assert_eq!(got.0, [1_000, 25_000, 37_000]);
    // A gate of no frames is one frame: no echo ends before it starts.
    assert_eq!(got.1, [1_000, 25_001, 37_001]);
}

#[test]
fn a_synced_echo_follows_a_tempo_ramp() {
    // From 120 to 240 BPM over four beats, the tempo going up evenly in time: 2 beats a second
    // to 4 at 1.5 beats a second each second, so beat b is at (-2 + sqrt(4 + 3b)) / 1.5 seconds.
    let map = TempoMap::new([
        TempoPoint::ramp_time(Beat::ZERO, Bpm::new(120.0).unwrap()),
        TempoPoint::step(Beat::new(4.0), Bpm::new(240.0).unwrap()),
    ])
    .unwrap();
    let seconds = |beat: f64| (-2.0 + (4.0 + 3.0 * beat).sqrt()) / 1.5;
    let beat_at = |frame: u64| {
        let t = frame as f64 / 48_000.0;
        2.0 * t + 0.75 * t * t
    };
    let frame = |beat: f64| (seconds(beat) * 48_000.0 - 1e-6).ceil() as u64;
    let transports = vec![(0, playing(stopped(map, MeterMap::default()), 0, 0.0))];
    let got = synced(transports, 1_000, 7_000);
    let on = beat_at(1_000);
    let gate = beat_at(7_000) - on;
    assert_eq!(got.0, [1_000, frame(on + 1.0), frame(on + 2.0)]);
    assert_eq!(
        got.1,
        [7_000, frame(on + 1.0 + gate), frame(on + 2.0 + gate)]
    );
}

#[test]
fn a_loop_wrap_while_echoes_wait_neither_loses_nor_bunches_them() {
    // A loop of one beat, 120 BPM for its first half and 240 for its second: a lap is 12 000
    // frames and then 6 000, so one beat is 18 000 frames wherever it starts.
    let map = TempoMap::new([
        TempoPoint::step(Beat::ZERO, Bpm::new(120.0).unwrap()),
        TempoPoint::step(Beat::new(0.5), Bpm::new(240.0).unwrap()),
    ])
    .unwrap();
    let transport = looped(playing(stopped(map, MeterMap::default()), 0, 0.0), 0.0, 1.0);
    let got = synced(vec![(0, transport)], 1_000, 7_000);
    assert_eq!(got.0, [1_000, 19_000, 37_000]);
    assert_eq!(got.1, [7_000, 25_000, 43_000]);
}

#[test]
fn a_synced_delay_sees_every_wrap_inside_a_block() {
    // A loop of 750 frames and blocks of eight laps: at a constant tempo the beats pass as they
    // would without it.
    let transport = looped(
        playing(stopped(tempo(120.0), MeterMap::default()), 0, 0.0),
        0.0,
        1.0 / 32.0,
    );
    let got = synced_in(vec![(0, transport)], 1_000, 7_000, 6_000);
    assert_eq!(got.0, [1_000, 25_000, 49_000]);
    assert_eq!(got.1, [7_000, 31_000, 55_000]);
}

#[test]
fn a_seek_while_echoes_wait_leaves_them_their_beats() {
    let at = Frame::new(10_000);
    let mut machine = Machine::new(rolling());
    let seek = Command::Seek {
        to: Beat::new(100.0),
        at: at.into(),
    };
    machine.command(seek, Frame::ZERO).unwrap();
    let after = machine.advance(at).unwrap().clone();
    let got = synced(vec![(0, rolling()), (at.get(), after)], 1_000, 7_000);
    assert_eq!(got.0, [1_000, 25_000, 49_000]);
    assert_eq!(got.1, [7_000, 31_000, 55_000]);
}

#[test]
fn a_synced_delay_gives_the_same_frames_at_every_block_length() {
    let transports = || retempoed(&[(13_000, 13_000.0 / 24_000.0, 240.0)]);
    let map = TempoMap::new([
        TempoPoint::ramp_time(Beat::ZERO, Bpm::new(100.0).unwrap()),
        TempoPoint::step(Beat::new(2.0), Bpm::new(190.0).unwrap()),
    ])
    .unwrap();
    let ramped = looped(playing(stopped(map, MeterMap::default()), 0, 0.0), 0.0, 1.5);
    let published = synced_in(transports(), 1_000, 7_000, 512);
    let on_the_map = synced_in(vec![(0, ramped.clone())], 1_000, 7_000, 512);
    for block in [1, 17, 64, 333] {
        assert_eq!(
            synced_in(transports(), 1_000, 7_000, block),
            published,
            "{block}"
        );
        assert_eq!(
            synced_in(vec![(0, ramped.clone())], 1_000, 7_000, block),
            on_the_map,
            "{block}"
        );
    }
}

#[test]
fn a_note_played_while_stopped_is_echoed_at_the_tempo_of_the_position() {
    // Stopped on beat 0.5 at 120 BPM, a step to 240 ahead at beat 1: the position does not move,
    // so a beat is 24 000 frames.
    let map = TempoMap::new([
        TempoPoint::step(Beat::ZERO, Bpm::new(120.0).unwrap()),
        TempoPoint::step(Beat::new(1.0), Bpm::new(240.0).unwrap()),
    ])
    .unwrap();
    let transport = stopped(map, MeterMap::default())
        .with_playback(Playback::Stopped {
            beat: Beat::new(0.5),
        })
        .unwrap();
    let got = synced(vec![(0, transport)], 1_000, 7_000);
    assert_eq!(got.0, [1_000, 25_000, 49_000]);
    assert_eq!(got.1, [7_000, 31_000, 55_000]);
}
