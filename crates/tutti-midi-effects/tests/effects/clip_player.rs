//! [`ClipPlayer`]: the frames of a clip's events, and what a jump, a stop and another clip send.

use std::collections::BTreeMap;

use assert_no_alloc::assert_no_alloc;
use tutti_midi_effects::tutti_midi_file::clip::{ConfigurationHeader, SequenceData, Timeline};
use tutti_midi_effects::tutti_midi_file::smf::track::{Event, Track};
use tutti_midi_effects::tutti_midi_file::{Clip, Tick};
use tutti_midi_effects::tutti_timeline::{Command, Machine, StopMode, Transport};
use tutti_midi_effects::{ClipPlayer, ClipTimeline, ClipTimelineError};
use tutti_midi1::channel_voice;
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::{U7, U14};
use tutti_music::MeterMap;
use tutti_tempo::{TempoMap, TempoPoint};
use tutti_ump::midi2::{ChannelVoice, ControlValue, Velocity};
use tutti_ump::utility::TicksPerQuarterNote;
use tutti_ump::{Group, Message, Ump, sysex7};
use tutti_units::{Beat, Bpm, Frame};

use crate::common::{control, midi1, midi2, note, off, on};
use crate::player::*;

fn player() -> ClipPlayer {
    ClipPlayer::new(Group::MIN, 64)
}

/// A timeline of packets at their beats.
fn timeline(packets: impl IntoIterator<Item = (f64, Ump)>) -> Timeline {
    let mut timeline = Timeline::default();
    timeline.packets = packets
        .into_iter()
        .map(|(beat, packet)| (Beat::new(beat), packet))
        .collect();
    timeline
}

/// A clip of packets at their beats.
fn clip(packets: &[(f64, Ump)]) -> ClipTimeline {
    ClipTimeline::try_from(&timeline(packets.iter().copied())).unwrap()
}

fn program(number: u8) -> Ump {
    midi1(channel_voice::Message::ProgramChange(
        U7::new(number).unwrap(),
    ))
}

fn bend(value: u16) -> Ump {
    midi1(channel_voice::Message::PitchBend(U14::new(value).unwrap()))
}

/// What `player` plays of `clip` up to `end` from `start`, in blocks of `block`, each of
/// `transports` in force from its frame on.
fn play_from(
    player: &mut ClipPlayer,
    clip: &ClipTimeline,
    transports: &[(u64, Transport)],
    start: u64,
    end: u64,
    block: u64,
) -> Out {
    let mut out = Vec::with_capacity(4096);
    let mut from = start;
    while from < end {
        let change = transports.iter().map(|t| t.0).find(|&at| at > from);
        let to = (from + block).min(end).min(change.unwrap_or(end));
        let transport = &transports.iter().rev().find(|t| t.0 <= from).unwrap().1;
        assert_no_alloc(|| {
            player.process(
                clip,
                transport,
                Frame::new(from)..Frame::new(to),
                |at, p| {
                    assert!((from..to).contains(&at.get()), "{at:?} is out of its block");
                    out.push((at.get(), p));
                    true
                },
            );
        });
        from = to;
    }
    assert!(out.is_sorted_by_key(|sent| sent.0), "{out:?}");
    out
}

fn play(
    player: &mut ClipPlayer,
    clip: &ClipTimeline,
    transports: &[(u64, Transport)],
    end: u64,
) -> Out {
    play_from(player, clip, transports, 0, end, BLOCK)
}

/// [`rolling`] with `command` applied on frame `at`.
fn then(at: u64, command: Command) -> [(u64, Transport); 2] {
    let mut machine = Machine::new(rolling());
    machine.command(command, Frame::ZERO).unwrap();
    let after = machine.advance(Frame::new(at)).unwrap().clone();
    [(0, rolling()), (at, after)]
}

fn seek(at: u64, to: f64) -> [(u64, Transport); 2] {
    then(
        at,
        Command::Seek {
            to: Beat::new(to),
            at: Frame::new(at).into(),
        },
    )
}

/// The packets of `out` on frame `frame`.
fn at_frame(out: &Out, frame: u64) -> Vec<Ump> {
    out.iter()
        .filter(|sent| sent.0 == frame)
        .map(|sent| sent.1)
        .collect()
}

/// What a receiver has after the MIDI 1.0 packets of `out`: each controller, the program
/// (as controller 200) and the bend (as controller 201).
fn receiver(out: &Out) -> BTreeMap<u16, u16> {
    let mut values = BTreeMap::new();
    for &(_, packet) in out {
        let Ok(Message::Midi1ChannelVoice(_, voice)) = packet.decode() else {
            continue;
        };
        match voice {
            channel_voice::Message::ControlChange { controller, value } => {
                values.insert(u16::from(controller.get()), u16::from(value.get()));
            }
            channel_voice::Message::ProgramChange(number) => {
                values.insert(200, u16::from(number.get()));
            }
            channel_voice::Message::PitchBend(value) => {
                values.insert(201, value.get());
            }
            _ => {}
        }
    }
    values
}

#[test]
fn events_go_out_on_the_frames_of_their_beats_under_a_tempo_change() {
    let map = TempoMap::new([
        TempoPoint::step(Beat::ZERO, Bpm::new(120.0).unwrap()),
        TempoPoint::step(Beat::new(2.0), Bpm::new(60.0).unwrap()),
    ])
    .unwrap();
    let transport = playing(stopped(map, MeterMap::default()), 0, 0.0);
    let clip = clip(&[(0.0, on(60)), (1.5, off(60)), (2.0, on(62)), (2.5, off(62))]);
    for block in [1, 100, 512] {
        let out = play_from(
            &mut player(),
            &clip,
            &[(0, transport.clone())],
            0,
            80_000,
            block,
        );
        // Two beats of 24 000 frames, then beats of 48 000.
        assert_eq!(
            out,
            [
                (0, on(60)),
                (36_000, off(60)),
                (48_000, on(62)),
                (72_000, off(62)),
            ],
            "block {block}"
        );
    }
}

#[test]
fn a_loop_wrap_ends_the_note_it_cuts_and_plays_the_loop_again() {
    // The loop is one beat, 24 000 frames. Note 62 goes on past its end.
    let clip = clip(&[
        (0.25, on(60)),
        (0.75, off(60)),
        (0.875, on(62)),
        (1.5, off(62)),
    ]);
    for block in [1, 256, 513] {
        let transport = looped(rolling(), 0.0, 1.0);
        let out = play_from(&mut player(), &clip, &[(0, transport)], 0, 54_000, block);
        assert_eq!(
            ons(&out),
            [(6_000, 60), (21_000, 62), (30_000, 60), (45_000, 62)],
            "block {block}"
        );
        assert_eq!(
            offs(&out),
            [(18_000, 60), (24_000, 62), (42_000, 60), (48_000, 62)],
            "block {block}"
        );
    }
}

#[test]
fn an_event_on_the_loop_start_plays_on_the_frame_of_each_wrap() {
    let clip = clip(&[(1.0, on(60)), (1.25, off(60))]);
    let transport = looped(
        playing(stopped(tempo(130.0), MeterMap::default()), 0, 1.0),
        1.0,
        1.5,
    );
    let out = play(&mut player(), &clip, &[(0, transport)], 40_000);
    // A lap is 11 076.92 frames: each wrap is on the first frame past its time.
    assert_eq!(
        ons(&out),
        [(0, 60), (11_077, 60), (22_154, 60), (33_231, 60)]
    );
    // A quarter of a beat is 5 538.46 frames.
    assert_eq!(
        offs(&out),
        [(5_539, 60), (16_616, 60), (27_693, 60), (38_770, 60)]
    );
    no_stuck_note(&out);
}

#[test]
fn a_seek_ends_every_sounding_note_and_goes_on_from_the_new_position() {
    let clip = clip(&[
        (0.0, on(60)),
        (0.5, on(64)),
        (2.0, off(60)),
        (2.0, off(64)),
        (10.0, on(67)),
        (10.5, off(67)),
    ]);
    let mut player = player();
    let out = play(&mut player, &clip, &seek(30_000, 10.0), 50_000);
    assert_eq!(ons(&out), [(0, 60), (12_000, 64), (30_000, 67)]);
    assert_eq!(offs(&out), [(30_000, 60), (30_000, 64), (42_000, 67)]);
    no_stuck_note(&out);
    // The Note Offs come before the note at the new position.
    assert_eq!(note_of(at_frame(&out, 30_000)[2]), Some((true, 67)));
}

#[test]
fn a_stop_ends_all_notes_and_returns_the_controllers() {
    let clip = clip(&[
        (0.0, control(64, 127)),
        (0.0, control(7, 30)),
        (0.0, bend(100)),
        (0.0, on(60)),
        (8.0, off(60)),
    ]);
    let stop = then(
        30_000,
        Command::Stop {
            mode: StopMode::Pause,
            at: Frame::new(30_000).into(),
        },
    );
    let mut player = player();
    let out = play(&mut player, &clip, &stop, 40_000);
    no_stuck_note(&out);
    let stopped = at_frame(&out, 30_000);
    assert_eq!(note_of(stopped[0]), Some((false, 60)));
    assert_eq!(stopped[1..], [control(64, 0), control(7, 100), bend(8_192)]);
    assert!(player.is_idle(&stop[1].1));
    assert!(!player.is_idle(&stop[0].1));
}

#[test]
fn a_return_refused_on_a_stop_is_sent_again() {
    let clip = clip(&[(0.0, control(64, 127))]);
    let mut player = player();
    play(&mut player, &clip, &[(0, rolling())], 512);
    let halted = stopped(tempo(120.0), MeterMap::default());
    player.process(&clip, &halted, Frame::new(512)..Frame::new(768), |_, _| {
        false
    });
    assert_eq!(player.counts().refused_messages, 1);
    assert!(!player.is_idle(&halted));
    let out = play_from(
        &mut player,
        &clip,
        &[(0, halted.clone())],
        768,
        1_024,
        BLOCK,
    );
    assert_eq!(out, [(768, control(64, 0))]);
    assert!(player.is_idle(&halted));
}

/// Volume, pan, program and bend that change along a clip.
fn automated() -> ClipTimeline {
    clip(&[
        (0.0, control(7, 40)),
        (0.0, program(5)),
        (2.0, control(10, 20)),
        (3.0, bend(12_000)),
        (4.0, control(7, 80)),
        (4.0, program(9)),
        (20.0, on(60)),
    ])
}

#[test]
fn a_seek_chases_the_controllers_of_the_new_position() {
    let mut player = player();
    // Forward, past every change.
    let out = play(&mut player, &automated(), &seek(30_000, 5.0), 31_000);
    let chased: Out = out.iter().copied().filter(|s| s.0 == 30_000).collect();
    let state = receiver(&chased);
    assert_eq!(state.get(&200), Some(&9), "{chased:?}");
    assert_eq!(state.get(&7), Some(&80));
    assert_eq!(state.get(&10), Some(&20));
    assert_eq!(state.get(&201), Some(&12_000));
    // Back, to before the pan, the bend and the second volume: they return.
    let mut machine = Machine::new(seek(30_000, 5.0)[1].1.clone());
    machine
        .command(
            Command::Seek {
                to: Beat::new(1.0),
                at: Frame::new(31_000).into(),
            },
            Frame::new(30_000),
        )
        .unwrap();
    let back = machine.advance(Frame::new(31_000)).unwrap().clone();
    let out = play_from(
        &mut player,
        &automated(),
        &[(31_000, back)],
        31_000,
        32_000,
        BLOCK,
    );
    let state = receiver(&out);
    assert_eq!(state.get(&200), Some(&5), "{out:?}");
    assert_eq!(state.get(&7), Some(&40));
    assert_eq!(state.get(&10), Some(&64), "the pan returns to the centre");
    assert_eq!(state.get(&201), Some(&8_192), "the bend returns");
    // A controller the chase sets is not returned first.
    let volumes = out.iter().filter(|s| s.1 == control(7, 100)).count();
    assert_eq!(volumes, 0, "{out:?}");
}

#[test]
fn a_play_from_the_middle_chases_and_plays_from_there() {
    let transport = playing(stopped(tempo(120.0), MeterMap::default()), 0, 19.0);
    let out = play(&mut player(), &automated(), &[(0, transport)], 30_000);
    let state = receiver(&out);
    assert_eq!(state.get(&200), Some(&9), "{out:?}");
    assert_eq!(state.get(&7), Some(&80));
    assert_eq!(ons(&out), [(24_000, 60)]);
}

#[test]
fn a_loop_wrap_lifts_the_pedal_and_presses_it_again_where_the_loop_starts_with_it() {
    let clip = clip(&[(0.0, control(64, 127)), (0.5, on(60)), (0.75, off(60))]);
    let transport = looped(rolling(), 0.25, 1.0);
    let out = play(&mut player(), &clip, &[(0, transport)], 25_000);
    let wrapped = at_frame(&out, 24_000);
    // Lifted, and put down again by the chase, in that order.
    assert_eq!(wrapped[0], control(64, 0), "{out:?}");
    let pedal = ControllerNumber::DAMPER_PEDAL;
    let pressed = wrapped[1..].iter().any(|p| {
        matches!(
            p.decode(),
            Ok(Message::Midi1ChannelVoice(
                _,
                channel_voice::Message::ControlChange { controller, value },
            )) if controller == pedal && value.get() >= 64
        )
    });
    assert!(pressed, "{out:?}");
}

#[test]
fn releases_lift_a_pedal_only_a_chase_pressed() {
    // The damper goes down at beat 1 and playback starts at beat 2: only the chase sends it.
    let clip = clip(&[(1.0, control(64, 127)), (8.0, control(64, 0))]);
    let transport = playing(stopped(tempo(120.0), MeterMap::default()), 0, 2.0);
    let mut player = player();
    let out = play(&mut player, &clip, &[(0, transport)], 1_024);
    assert_eq!(out, [(0, control(64, 127))]);
    let mut ends = Vec::new();
    player.releases(|packet| {
        ends.push(packet);
        true
    });
    assert_eq!(ends, [control(64, 0)]);
}

#[test]
fn a_midi2_clip_is_chased_in_midi2() {
    let volume = midi2(ChannelVoice::control_change(
        ControllerNumber::CHANNEL_VOLUME,
        ControlValue::new(0x1234_5678),
    ));
    let strike = midi2(ChannelVoice::note_on(note(60), Velocity::new(0x8000)));
    let clip = clip(&[(0.0, volume), (8.0, strike)]);
    let out = play(&mut player(), &clip, &seek(30_000, 4.0), 31_000);
    assert_eq!(at_frame(&out, 30_000), [volume]);
}

#[test]
fn the_chase_carries_a_system_exclusive() {
    // General MIDI 2 System On, to all devices.
    let system_on: Vec<Ump> = sysex7::Packets::from_payload(
        Group::MIN,
        sysex7::Payload::try_from([0x7E, 0x7F, 0x09, 0x03].as_slice()).unwrap(),
    )
    .collect();
    let clip = clip(&[(1.0, system_on[0]), (8.0, on(60))]);
    let out = play(&mut player(), &clip, &seek(30_000, 4.0), 31_000);
    assert_eq!(at_frame(&out, 30_000), system_on);
}

#[test]
fn another_clip_ends_the_notes_of_the_one_before_and_is_chased() {
    let first = clip(&[(0.0, control(10, 0)), (0.0, on(60)), (8.0, off(60))]);
    let second = clip(&[(0.0, control(7, 50)), (1.0, on(62))]);
    let mut player = player();
    play(&mut player, &first, &[(0, rolling())], 12_000);
    assert_no_alloc(|| player.clip_replaced());
    let out = play_from(
        &mut player,
        &second,
        &[(0, rolling())],
        12_000,
        25_000,
        BLOCK,
    );
    assert_eq!(offs(&out), [(12_000, 60)]);
    assert_eq!(ons(&out), [(24_000, 62)]);
    let state = receiver(&out);
    assert_eq!(state.get(&10), Some(&64), "{out:?}");
    assert_eq!(state.get(&7), Some(&50));
}

#[test]
fn a_clip_is_in_the_order_of_its_beats_and_refuses_what_is_no_beat() {
    let sorted = clip(&[(1.0, off(60)), (0.0, on(60)), (1.0, on(62))]);
    let packets: Vec<Ump> = sorted.packets().iter().map(|e| e.1).collect();
    assert_eq!(packets, [on(60), off(60), on(62)]);
    assert!(matches!(
        ClipTimeline::try_from(&timeline([(f64::INFINITY, on(60))])),
        Err(ClipTimelineError::NotFinite(_))
    ));
    let many = |count| ClipTimeline::try_from(&timeline((0..count).map(|_| (0.0, on(60)))));
    assert!(many(ClipTimeline::CAPACITY).is_ok());
    assert_eq!(
        many(ClipTimeline::CAPACITY + 1),
        Err(ClipTimelineError::TooLong)
    );
}

#[test]
fn a_clip_file_and_a_standard_midi_file_give_the_same_clip() {
    let clip_file = Clip::new(
        TicksPerQuarterNote::new(96).unwrap(),
        ConfigurationHeader::new(),
        SequenceData::new()
            .push(Tick::new(48), on(60))
            .unwrap()
            .push(Tick::new(96), off(60))
            .unwrap(),
    )
    .unwrap();
    let voice = |packet: Ump| match packet.decode() {
        Ok(Message::Midi1ChannelVoice(address, message)) => Event::Midi {
            channel: address.channel,
            message,
        },
        other => panic!("not MIDI 1.0: {other:?}"),
    };
    let track = Track::new()
        .push(Tick::new(48), voice(on(60)))
        .unwrap()
        .push(Tick::new(96), voice(off(60)))
        .unwrap();
    let from_clip = ClipTimeline::try_from(&clip_file.timeline()).unwrap();
    let from_smf = track.timeline(TicksPerQuarterNote::new(96).unwrap());
    let from_smf = ClipTimeline::try_from(&from_smf).unwrap();
    assert_eq!(from_clip, clip(&[(0.5, on(60)), (1.0, off(60))]));
    assert_eq!(from_smf, from_clip);
}

/// The most steps a call reads for a chase.
const STEPS: usize = ClipPlayer::CHASE_STEPS;

/// The damper down, then two and a half calls' worth of volumes, one each thousandth of a beat
/// from beat 0, so the `i`th is at beat `i / 1000` with value `i % 100`; an expression at beat 3;
/// more notes than a call reads events at beat 3.5; and on beat 5 a note, with a modulation a
/// thousandth of a beat on.
fn dense() -> ClipTimeline {
    let mut packets = vec![(0.0, control(64, 127))];
    packets.extend((0..STEPS * 5 / 2).map(|i| (i as f64 / 1_000.0, control(7, (i % 100) as u8))));
    packets.push((3.0, control(11, 20)));
    for _ in 0..STEPS {
        packets.extend([(3.5, on(62)), (3.5, off(62))]);
    }
    packets.extend([(5.0, on(67)), (5.001, control(1, 33)), (5.5, off(67))]);
    clip(&packets)
}

/// What `out` has on the frames of `frames`.
fn within(out: &Out, frames: std::ops::Range<u64>) -> Out {
    out.iter()
        .copied()
        .filter(|sent| frames.contains(&sent.0))
        .collect()
}

/// `from` with a seek to `to` on frame `at`.
fn sought(from: &Transport, since: u64, at: u64, to: f64) -> Transport {
    let mut machine = Machine::new(from.clone());
    let seek = Command::Seek {
        to: Beat::new(to),
        at: Frame::new(at).into(),
    };
    machine.command(seek, Frame::new(since)).unwrap();
    machine.advance(Frame::new(at)).unwrap().clone()
}

#[test]
fn a_long_chase_is_read_over_calls_and_sent_with_what_it_had_to_wait_for() {
    // Beat 1.28: the seek is on the first frame of a block.
    let at = 120 * BLOCK;
    let clip = dense();
    let mut player = player();
    let out = play(&mut player, &clip, &seek(at, 5.0), at + 20_000);
    // The notes are no part of it: 2 562 events are read, in three calls.
    let done = at + 2 * BLOCK;
    assert_eq!(within(&out, at..done), [(at, control(64, 0))]);
    let told = at_frame(&out, done);
    let state = receiver(&within(&out, done..done + 1));
    assert_eq!(state.get(&64), Some(&127));
    assert_eq!(
        state.get(&7),
        Some(&59),
        "the last of the volumes, {told:?}"
    );
    assert_eq!(state.get(&11), Some(&20));
    // The note of the new position and the modulation after it, late.
    assert_eq!(told[told.len() - 2..], [on(67), control(1, 33)]);
    assert_eq!(ons(&within(&out, at..at + 20_000)), [(done, 67)]);
    // Its Note Off is on its own frame.
    assert_eq!(offs(&within(&out, at..at + 20_000)), [(at + 12_000, 67)]);
}

#[test]
fn a_seek_back_reads_from_the_start_and_a_seek_on_reads_the_rest() {
    let clip = dense();
    let mut player = player();
    let first = 120 * BLOCK;
    let [_, (_, ahead)] = seek(first, 5.0);
    play(&mut player, &clip, &seek(first, 5.0), first + 4 * BLOCK);
    // Back to beat 2: 2 001 events from the start, in two calls.
    let back_at = first + 4 * BLOCK;
    let back = sought(&ahead, first, back_at, 2.0);
    let out = play_from(
        &mut player,
        &clip,
        &[(back_at, back.clone())],
        back_at,
        back_at + 4 * BLOCK,
        BLOCK,
    );
    let done = back_at + BLOCK;
    assert!(
        within(&out, back_at..done)
            .iter()
            .all(|s| s.1 != control(7, 99))
    );
    let told = at_frame(&out, done);
    assert_eq!(receiver(&within(&out, done..done + 1)).get(&11), Some(&127));
    // The status at beat 2, then the volumes of the frames waited for.
    let volumes: Vec<Ump> = std::iter::once(99)
        .chain(0..=10)
        .map(|value| control(7, value))
        .collect();
    let told: Vec<Ump> = told
        .into_iter()
        .filter(|&p| (0..100).any(|value| p == control(7, value)))
        .collect();
    assert_eq!(told, volumes);
    // On to beat 5 again: 561 more, in the call of the seek.
    let on_at = back_at + 4 * BLOCK;
    let onward = sought(&back, back_at, on_at, 5.0);
    let out = play_from(
        &mut player,
        &clip,
        &[(on_at, onward)],
        on_at,
        on_at + BLOCK,
        BLOCK,
    );
    let state = receiver(&out);
    assert_eq!(state.get(&7), Some(&59), "{out:?}");
    assert_eq!(state.get(&11), Some(&20));
    assert_eq!(ons(&out), [(on_at, 67)]);
}

#[test]
fn the_loop_wraps_of_one_call_share_what_it_reads() {
    let mut packets: Vec<(f64, Ump)> = (0..STEPS * 5 / 2)
        .map(|i| (i as f64 / 4_000.0, control(7, (i % 100) as u8)))
        .collect();
    packets.extend([(1.01, on(60)), (1.02, off(60))]);
    let clip = clip(&packets);
    // A lap of 750 frames, so blocks of 2 048 wrap two or three times each.
    let transport = looped(
        playing(stopped(tempo(120.0), MeterMap::default()), 0, 1.0),
        1.0,
        1.03125,
    );
    let out = play_from(&mut player(), &clip, &[(0, transport)], 0, 8_192, 2_048);
    // Read in the calls at 0, 2 048 and 4 096, whatever the wraps between.
    assert_eq!(out[0], (4_096, control(7, 59)), "{out:?}");
    // The note of the lap under way, late, then each lap on its frames.
    assert_eq!(ons(&out)[..2], [(4_096, 60), (4_740, 60)]);
    no_stuck_note(&within(&out, 0..7_500));
}

#[test]
fn a_stop_during_a_chase_ends_it() {
    let at = 120 * BLOCK;
    let clip = dense();
    let mut player = player();
    play(&mut player, &clip, &seek(at, 5.0), at + BLOCK);
    let halted = stopped(tempo(120.0), MeterMap::default());
    let out = play_from(
        &mut player,
        &clip,
        &[(at + BLOCK, halted.clone())],
        at + BLOCK,
        at + 8 * BLOCK,
        BLOCK,
    );
    // The volume the clip had moved returns, and nothing of the chase follows.
    assert_eq!(out, [(at + BLOCK, control(7, 100))]);
    assert!(player.is_idle(&halted));
}

#[test]
fn a_system_exclusive_takes_the_steps_of_64_events() {
    // General MIDI 2 System On, to all devices: one packet, 16 of which are a call's steps.
    let system_on: Vec<Ump> = sysex7::Packets::from_payload(
        Group::MIN,
        sysex7::Payload::try_from([0x7E, 0x7F, 0x09, 0x03].as_slice()).unwrap(),
    )
    .collect();
    let mut packets: Vec<(f64, Ump)> = (0..STEPS / 64 * 5 / 2)
        .map(|i| (i as f64 / 1_000.0, system_on[0]))
        .collect();
    packets.push((3.0, control(7, 20)));
    let clip = clip(&packets);
    let at = 120 * BLOCK;
    let out = play(&mut player(), &clip, &seek(at, 5.0), at + 4 * BLOCK);
    let done = at + 2 * BLOCK;
    assert_eq!(within(&out, at..done), []);
    assert_eq!(receiver(&within(&out, done..done + 1)).get(&7), Some(&20));
}

#[test]
fn every_wrap_inside_a_block_plays_the_loop_again() {
    // A loop of 750 frames with a note at its start, never ended by the clip, and one block of
    // eight laps: more wraps than one listing of a transport's jumps holds.
    let transport = looped(rolling(), 0.0, 1.0 / 32.0);
    let out = play_from(
        &mut player(),
        &clip(&[(0.0, on(60))]),
        &[(0, transport)],
        0,
        6_000,
        6_000,
    );
    let ons_at: Vec<_> = (0..8).map(|lap| (750 * lap, 60)).collect();
    let offs_at: Vec<_> = (1..8).map(|lap| (750 * lap, 60)).collect();
    assert_eq!(ons(&out), ons_at);
    assert_eq!(offs(&out), offs_at);
}
