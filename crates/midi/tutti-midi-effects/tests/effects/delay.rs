//! [`MidiDelay`].

use tutti_midi_effects::tutti_timeline::{Command, Machine, StopMode};
use tutti_midi_effects::{DelaySettings, MidiDelay};
use tutti_midi1::{U7, channel_voice};
use tutti_music::MeterMap;
use tutti_tempo::{TempoMap, TempoPoint};
use tutti_ump::{Message, Ump};
use tutti_units::{Beat, Bpm, Frame, Normalized};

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
    assert_eq!(offs(&out), [(100, 60), (24_100, 60), (72_100, 60)]);
}

#[test]
fn a_full_queue_refuses_and_counts() {
    // Room for three echoes: six events.
    let mut full = delay(3, 1.0, 6);
    let events = [(0, on(60)), (1, on(64)), (100, off(60)), (100, off(64))];
    let out = render(&mut full, &Timing::Seconds(0.01), &events, 3_000);
    let echoed = |key| ons(&out).iter().filter(|o| o.1 == key).count() - 1;
    assert_eq!((echoed(60), echoed(64)), (3, 0));
    assert_eq!(full.counts().refused_notes, 3);
    no_stuck_note(&out);
    // Room for two: the third echo of the first note is refused.
    let mut short = delay(3, 1.0, 4);
    let out = render(&mut short, &Timing::Seconds(0.01), &events[..1], 3_000);
    assert_eq!(ons(&out).len(), 3);
    assert_eq!(short.counts().refused_notes, 1);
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
