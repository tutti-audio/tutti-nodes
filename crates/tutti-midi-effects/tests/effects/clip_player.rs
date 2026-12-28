//! [`ClipPlayer`]: the frames of a clip's events, and what a jump, a stop and another clip send.
//!
//! A play is not known before its frame, so a player comes into its clip one frame after it: what
//! is on the first frame of a play goes out on the next one.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use assert_no_alloc::assert_no_alloc;
use tutti_general_midi::channel::Role;
use tutti_general_midi::mpe;
use tutti_general_midi::receiver::{Config, GeneralMidi, InitializedMode, Level2, Modes, Receiver};
use tutti_general_midi::tutti_midi_receiver::{ChannelItem, ChannelValue};
use tutti_general_midi::{chorus, reverb, slot_path};
use tutti_midi_effects::tutti_midi_file::clip::{ConfigurationHeader, SequenceData, Timeline};
use tutti_midi_effects::tutti_midi_file::smf::track::{Event, Track};
use tutti_midi_effects::tutti_midi_file::{Clip, Tick};
use tutti_midi_effects::tutti_timeline::{Command, Machine, StopMode, Transport};
use tutti_midi_effects::{ClipPlayer, ClipTimeline, ClipTimelineError, MidiClipConfig};
use tutti_midi1::channel_voice::NoteNumber;
use tutti_midi1::control_change::ControllerNumber;
use tutti_midi1::data_types::U28;
use tutti_midi1::parameter_number::Nrpn;
use tutti_midi1::parameter_number::Rpn;
use tutti_midi1::receiver::PedalsAndModes;
use tutti_midi1::{MidiChannel, U7, U14};
use tutti_midi1::{channel_voice, system};
use tutti_music::MeterMap;
use tutti_tempo::{TempoMap, TempoPoint};
use tutti_ump::midi2::{Bank, BendValue, ChannelVoice, ControlValue, Velocity};
use tutti_ump::reserved::MaybeReserved;
use tutti_ump::utility::TicksPerQuarterNote;
use tutti_ump::{Address, Form, Group, Message, Ump, sysex7};
use tutti_units::{Beat, Bpm, Frame, Losses, Semitones};
use tutti_universal_sysex::controller_destination_setting::{
    ControlSource, ControllerNumber as Routed, Destination, Message as Setting,
};
use tutti_universal_sysex::device_control::Message as DeviceControl;
use tutti_universal_sysex::device_control::global_parameter_control::{
    Message as GlobalParameters, Parameter, ParameterIdWidth, ValueWidth,
};
use tutti_universal_sysex::key_based_instrument_control::{
    Control, ControllerNumber as KeyController, Message as KeyMessage,
};
use tutti_universal_sysex::tuning::{
    Capacity, NonRealTime as Dumps, Offsets, RealTime as Tuning, ScaleOctave,
};
use tutti_universal_sysex::universal::{self, NonRealTime, RealTime};
use tutti_universal_sysex::{Addressed, DeviceId, Recipient, Universal};

use crate::common::{control, midi1, midi2, note, off, on};
use crate::player::*;

pub(crate) fn player() -> ClipPlayer {
    ClipPlayer::new(64)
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
pub(crate) fn clip(packets: &[(f64, Ump)]) -> ClipTimeline {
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

/// `content` from the start of the song, with no end.
pub(crate) fn placed(content: &ClipTimeline) -> MidiClipConfig {
    MidiClipConfig::new(content.clone(), Beat::ZERO)
}

/// What `player` plays of `clip` up to `end` from `start`, in blocks of `block`, each of
/// `transports` in force from its frame on.
pub(crate) fn play_from(
    player: &mut ClipPlayer,
    clip: &ClipTimeline,
    transports: &[(u64, Transport)],
    start: u64,
    end: u64,
    block: u64,
) -> Out {
    play_placed(player, &placed(clip), transports, start, end, block)
}

/// [`play_from`] of a clip with a place of its own.
pub(crate) fn play_placed(
    player: &mut ClipPlayer,
    clip: &MidiClipConfig,
    transports: &[(u64, Transport)],
    start: u64,
    end: u64,
    block: u64,
) -> Out {
    let mut out = Vec::with_capacity(1 << 16);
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

pub(crate) fn play(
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

pub(crate) fn seek(at: u64, to: f64) -> [(u64, Transport); 2] {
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
pub(crate) fn receiver(out: &Out) -> BTreeMap<u16, u16> {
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
                (1, on(60)),
                (36_000, off(60)),
                (48_000, on(62)),
                (72_000, off(62)),
            ],
            "block {block}"
        );
    }
}

/// A System Reset in a clip goes out, and the notes it cuts get their Note Offs after it.
#[test]
fn a_system_reset_of_the_clip_goes_out_and_ends_its_notes() {
    let reset = Ump::from(Message::System(
        Group::MIN,
        system::Message::RealTime(system::RealTime::Reset),
    ));
    let clip = clip(&[(0.0, on(60)), (0.5, reset)]);
    let out = play(&mut player(), &clip, &[(0, rolling())], 20_000);
    let notes: Vec<_> = out
        .iter()
        .filter(|&&(_, packet)| packet == reset || note_of(packet).is_some())
        .copied()
        .collect();
    assert_eq!(notes.len(), 3, "{out:?}");
    assert_eq!(notes[1], (12_000, reset));
    assert_eq!(offs(&out), [(12_000, 60)]);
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
        [(1, 60), (11_077, 60), (22_154, 60), (33_231, 60)]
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
    assert_eq!(ons(&out), [(1, 60), (12_000, 64), (30_000, 67)]);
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
    // Volume is a pair (CC 7 and CC 39), and both halves go back.
    assert_eq!(
        stopped[1..],
        [control(64, 0), control(7, 100), control(39, 0), bend(8_192)]
    );
    assert!(player.is_idle(&stop[1].1));
    assert!(!player.is_idle(&stop[0].1));
}

#[test]
fn a_return_refused_on_a_stop_is_sent_again() {
    let clip = clip(&[(0.0, control(64, 127))]);
    let mut player = player();
    play(&mut player, &clip, &[(0, rolling())], 512);
    let halted = stopped(tempo(120.0), MeterMap::default());
    player.process(
        &placed(&clip),
        &halted,
        Frame::new(512)..Frame::new(768),
        |_, _| false,
    );
    assert_eq!(player.counts().refused_messages, Losses::refused(1));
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
    // The returns come first: what the chase sets is not undone by them.
    let at_return = out.iter().position(|s| s.1 == control(7, 100));
    let at_volume = out.iter().position(|s| s.1 == control(7, 40));
    assert!(at_return < at_volume, "{out:?}");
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
    assert_eq!(out, [(1, control(64, 127))]);
    let mut ends = Vec::new();
    player.for_each_release(|packet| {
        ends.push(packet);
        true
    });
    assert_eq!(ends, [control(64, 0)]);
}

/// Playing from beat 4 from frame 0.
fn from_beat_4() -> [(u64, Transport); 1] {
    let stopped = stopped(tempo(120.0), MeterMap::default());
    [(0, playing(stopped, 0, 4.0))]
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
    // The output has it: nothing goes again.
    assert_eq!(at_frame(&out, 30_000), []);
    // A fresh output is told it, in MIDI 2.0.
    let out = play(&mut player(), &clip, &from_beat_4(), 1_000);
    assert_eq!(at_frame(&out, 1), [volume]);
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
    // The output has it: nothing goes again.
    assert_eq!(at_frame(&out, 30_000), []);
    let out = play(&mut player(), &clip, &from_beat_4(), 1_000);
    assert_eq!(at_frame(&out, 1), system_on);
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

/// The controllers each Channel of each Group has in [`wide`], none at its default.
const CONTROLLERS: [u8; 17] = [
    1, 5, 7, 10, 11, 64, 65, 71, 72, 73, 74, 75, 76, 77, 78, 91, 93,
];

/// A clip that sets 16 Channels of 16 Groups: 4 352 messages before beat 1, more than a call's
/// steps, and the status at a place after them takes as many.
fn wide() -> ClipTimeline {
    let mut packets = Vec::new();
    for group in 0..16 {
        for channel in 0..16 {
            for controller in CONTROLLERS {
                let address = Address {
                    group: Group::new(group).unwrap(),
                    channel: MidiChannel::new(channel).unwrap(),
                };
                let change = channel_voice::Message::ControlChange {
                    controller: ControllerNumber::new(controller).unwrap(),
                    value: U7::new(99).unwrap(),
                };
                let at = packets.len() as f64 / 8_000.0;
                packets.push((at, Ump::from(Message::midi1(address, change))));
            }
        }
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

#[test]
fn a_long_chase_is_read_over_calls_and_sent_with_what_it_had_to_wait_for() {
    // Beat 1.28: the seek is on the first frame of a block.
    let at = 120 * BLOCK;
    let clip = wide();
    let mut player = player();
    let out = play(&mut player, &clip, &seek(at, 5.0), at + 20_000);
    // Part of the Groups in the call of the seek, and the rest in the next. The note and the
    // modulation after it wait for all of them.
    let done = at + BLOCK;
    assert!(within(&out, at..done).len() > 100);
    assert!(within(&out, at..done).iter().all(|s| s.1 != on(67)));
    assert_eq!(ons(&within(&out, at..at + 20_000)), [(done, 67)]);
    let told = at_frame(&out, done);
    assert_eq!(told[told.len() - 2..], [on(67), control(1, 33)]);
    // Its Note Off is on its own frame.
    assert_eq!(offs(&within(&out, at..at + 20_000)), [(at + 12_000, 67)]);
}

#[test]
fn a_loop_that_wraps_before_its_chase_is_over_goes_on_with_it() {
    // A lap of 750 frames from beat 5, so blocks of 2 048 wrap two or three times each.
    let transport = looped(
        playing(stopped(tempo(120.0), MeterMap::default()), 0, 5.0),
        5.0,
        5.03125,
    );
    let out = play_from(&mut player(), &wide(), &[(0, transport)], 0, 8_192, 2_048);
    // The second call ends it, on its first frame.
    assert_eq!(ons(&out)[..1], [(2_048, 67)]);
    no_stuck_note(&within(&out, 0..7_500));
}

#[test]
fn a_stop_during_a_chase_ends_it() {
    let at = 120 * BLOCK;
    let clip = wide();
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
    // What the chase had moved returns, over calls as a chase goes, and nothing follows it.
    assert!(!out.is_empty());
    for n in 1..8 {
        let call = out.iter().filter(|s| s.0 == at + n * BLOCK).count();
        assert!(call <= MOST_A_CALL, "{call} packets in call {n}");
    }
    assert!(out.iter().all(|s| s.0 < at + 4 * BLOCK));
    assert_eq!(receiver(&out).get(&7), Some(&100));
    assert_eq!(receiver(&out).get(&64), Some(&0));
    assert!(player.is_idle(&halted));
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
    // The play is not known before frame 0, so the first lap's note goes out on frame 1.
    let ons_at: Vec<_> = (0..8).map(|lap| ((750 * lap).max(1), 60)).collect();
    let offs_at: Vec<_> = (1..8).map(|lap| (750 * lap, 60)).collect();
    assert_eq!(ons(&out), ons_at);
    assert_eq!(offs(&out), offs_at);
}

/// The tuning programs of [`retuned`]: all of one bank of 128 but program 0.
const PROGRAMS: u8 = 127;

/// A Single Note Tuning Change that gives every key of `program` the pitch of the key `down`
/// below the highest.
fn dump(program: u8) -> impl Iterator<Item = Ump> {
    let mut payload = vec![0x7F, 0x7F, 0x08, 0x02, program, 127];
    payload.extend((0..127).flat_map(|key| [key, 126 - key, 0x40, 0]));
    let payload = sysex7::Payload::try_from(payload.as_slice()).unwrap();
    sysex7::Packets::from_payload(Group::MIN, payload)
        .collect::<Vec<_>>()
        .into_iter()
}

/// A MIDI 2.0 clip that retunes 127 tuning programs after beat 1, selects program 5 on the
/// first Channel, and has a note on beat 4.
fn retuned() -> Vec<(f64, Ump)> {
    let mut packets = Vec::new();
    for program in 1..=PROGRAMS {
        let at = 1.0 + f64::from(program) / 1_000.0;
        packets.extend(dump(program).map(|packet| (at, packet)));
    }
    let select = ChannelVoice::RegisteredController {
        controller: Rpn::TUNING_PROGRAM_SELECT,
        value: ControlValue::new(5 << 25),
    };
    packets.push((1.5, midi2(select)));
    packets.extend([(4.0, on(67)), (4.5, off(67))]);
    packets
}

/// A receiver as the player's chases are read by, told `packets`.
fn told(packets: impl IntoIterator<Item = Ump>) -> Box<Receiver<u32>> {
    let level = Level2::new().with_recommended_ignores(false);
    let config = Config::new(NonZeroUsize::MIN, Semitones::new(48.0), Capacity::DEFAULT)
        .with_modes(Modes::GeneralMidi(GeneralMidi::Level2(level)))
        .with_nrpn();
    let mut receiver = Box::new(Receiver::<u32>::new(Group::MIN, config));
    let mut reader = universal::Reader::new(Group::MIN, DeviceId::DEFAULT);
    for packet in packets {
        match packet.decode() {
            Ok(Message::Midi2ChannelVoice(address, voice)) => {
                receiver.receive(address.channel, voice, 0, |_| None);
            }
            Ok(Message::Midi1ChannelVoice(address, voice)) => {
                if let Some(voice) = receiver.translate(address.channel, voice) {
                    receiver.receive(address.channel, voice, 0, |_| None);
                }
            }
            _ => {
                if let Some(universal::Received::Message(heard)) = reader.push(packet) {
                    receiver.receive_universal(heard);
                }
            }
        }
    }
    receiver
}

fn whole_chase(receiver: &Receiver<u32>) -> Vec<Ump> {
    let mut packets = Vec::new();
    receiver.chase(|packet| packets.push(packet));
    packets
}

/// Asserts that `got` reads and acts as `want` does, on every Channel. What a receiver was told
/// is not compared where it acts as what it starts with.
pub(crate) fn assert_reads_as(got: &Receiver<u32>, want: &Receiver<u32>, what: &str) {
    assert_eq!(got.status(), want.status(), "{what}");
    assert_eq!(got.reverb(), want.reverb(), "{what}");
    assert_eq!(got.chorus(), want.chorus(), "{what}");
    let (a, b) = (got.universal_receiver(), want.universal_receiver());
    assert_eq!(a.master(), b.master(), "{what}");
    // Every stored tuning program of the first bank, selected or not.
    for program in (0..128).filter_map(U7::new) {
        let of = |store: &tutti_universal_sysex::tuning::Store| {
            (0..128)
                .filter_map(NoteNumber::new)
                .map(|key| store.program_offset(U7::MIN, program, key))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            of(a.tuning()),
            of(b.tuning()),
            "{what}, program {}",
            program.get()
        );
    }
    let voice = (a.channel_voice_receiver(), b.channel_voice_receiver());
    for channel in MidiChannel::all() {
        let what = format!("{what}, Channel {}", channel.get());
        assert_eq!(got.role(channel), want.role(channel), "{what}");
        // A number told to `got` alone does not differ by that: no message makes it untold.
        let items = voice.1.items(channel).differences(&voice.0.items(channel));
        // A program goes by the bank it plays, not by whether a message named the bank.
        let program = ChannelItem::Value(ChannelValue::Program);
        let differs: Vec<_> = items.iter().filter(|&item| item != program).collect();
        assert_eq!(differs, [], "{what}");
        assert_eq!(got.program(channel), want.program(channel), "{what}");
        assert_eq!(
            voice.0.parameters(channel).collect::<Vec<_>>(),
            voice.1.parameters(channel).collect::<Vec<_>>(),
            "{what}"
        );
        assert_eq!(
            a.controller_destinations(channel),
            b.controller_destinations(channel),
            "{what}"
        );
        for key in (0..128).filter_map(NoteNumber::new) {
            let of = |receiver: &Receiver<u32>| {
                (
                    receiver.key_controls(channel, key),
                    receiver.key_pan(channel, key),
                    receiver.universal_receiver().pitch_of_key(channel, key),
                )
            };
            assert_eq!(of(got), of(want), "{what}, key {}", key.get());
        }
    }
}

/// The System Exclusive messages of `packets`, each with whether it is the dump of a program
/// other than 5, which nothing selects: one of the second pass.
fn messages(packets: &[Ump]) -> Vec<(bool, Vec<Ump>)> {
    let mut reader = universal::Reader::new(Group::MIN, DeviceId::DEFAULT);
    let (mut messages, mut message) = (Vec::new(), Vec::new());
    for &packet in packets {
        if !matches!(packet.decode(), Ok(Message::SysEx7(..))) {
            continue;
        }
        message.push(packet);
        if let Some(universal::Received::Message(heard)) = reader.push(packet) {
            let late = matches!(
                heard.message,
                Universal::RealTime(RealTime::MidiTuningStandard(Tuning::NoteChange {
                    program, ..
                })) if program.get() != 5
            ) || matches!(
                heard.message,
                Universal::NonRealTime(NonRealTime::MidiTuningStandard(
                    Dumps::KeyBasedTuningDump { program, .. }
                )) if program.get() != 5
            );
            messages.push((late, std::mem::take(&mut message)));
        }
    }
    messages
}

/// `chase` as the player sends it: the dumps of the programs other than 5 after all the rest.
fn in_two_passes(chase: &[Ump]) -> Vec<Ump> {
    let mut dumps = messages(chase).into_iter();
    let (mut first, mut second) = (Vec::new(), Vec::new());
    for &packet in chase {
        match packet.decode() {
            Ok(Message::SysEx7(_, sent)) => {
                // A message goes where its last packet is.
                if matches!(sent.form(), Form::Complete | Form::End) {
                    let (late, message) = dumps.next().unwrap();
                    if late { &mut second } else { &mut first }.extend(message);
                }
            }
            _ => first.push(packet),
        }
    }
    first.extend(second);
    first
}

/// What a player sends in each of 40 calls from frame 0 under `transport`.
fn calls(player: &mut ClipPlayer, clip: &ClipTimeline, transport: Transport) -> Vec<Out> {
    (0..40)
        .map(|n| {
            let transports = [(0, transport.clone())];
            let start = n * BLOCK;
            play_from(player, clip, &transports, start, start + BLOCK, BLOCK)
        })
        .collect()
}

/// The frames before the jump of [`sought_from_the_middle`]: four calls read the clip up to
/// beat 2, and the fifth sends the first of its chase.
const BEFORE_THE_JUMP: u64 = 5 * BLOCK;

/// Playing from beat 2, and from `to` five calls on.
fn sought_from_the_middle(to: f64) -> [(u64, Transport); 2] {
    sought_on(to, BEFORE_THE_JUMP)
}

/// Playing from beat 2, and from `to` on frame `at`.
fn sought_on(to: f64, at: u64) -> [(u64, Transport); 2] {
    let before = playing(stopped(tempo(120.0), MeterMap::default()), 0, 2.0);
    let mut machine = Machine::new(before.clone());
    let command = Command::Seek {
        to: Beat::new(to),
        at: Frame::new(at).into(),
    };
    machine.command(command, Frame::ZERO).unwrap();
    [
        (0, before),
        (at, machine.advance(Frame::new(at)).unwrap().clone()),
    ]
}

/// The most one call sends of a chase: the packets that end its writing, the message that reaches
/// them, and the few messages that are no tuning program.
const MOST_A_CALL: usize = 4_096 + 68 + 16;

#[test]
fn a_chase_of_127_tuning_programs_is_the_whole_chase_in_pieces() {
    let packets = retuned();
    let clip = clip(&packets);
    // Play from beat 2: nothing is returned.
    let transport = playing(stopped(tempo(120.0), MeterMap::default()), 0, 2.0);
    let calls = calls(&mut player(), &clip, transport);
    for call in &calls {
        assert!(call.len() <= MOST_A_CALL, "{} packets", call.len());
    }
    let sending = calls.iter().filter(|call| !call.is_empty()).count();
    assert!(sending >= 3, "{sending} calls");
    let sent: Vec<Ump> = calls.concat().iter().map(|sent| sent.1).collect();
    let before = packets.iter().filter(|p| p.0 < 2.0).map(|p| p.1);
    let want = in_two_passes(&whole_chase(&told(before)));
    assert!(want.len() > 8_000, "{}", want.len());
    assert!(sent == want, "{} packets, want {}", sent.len(), want.len());
}

#[test]
fn a_jump_in_the_middle_of_a_chase_in_pieces_ends_in_the_state_of_the_new_position() {
    let packets = retuned();
    let clip = clip(&packets);
    // Back to the start with the chase part way, where no program is retuned.
    let at = BEFORE_THE_JUMP;
    let transports = sought_from_the_middle(0.0);
    let mut player = player();
    let out = play_from(&mut player, &clip, &transports, 0, at + 40 * BLOCK, BLOCK);
    let heard = told(out.iter().map(|sent| sent.1));
    let before = out.iter().filter(|sent| sent.0 < at).count();
    let whole = in_two_passes(&whole_chase(&told(
        packets.iter().filter(|p| p.0 < 2.0).map(|p| p.1),
    )));
    assert!(
        before > 0 && before < whole.len(),
        "{before} of {}",
        whole.len()
    );
    assert_reads_as(&heard, &told([]), "back at the start");
}

/// Two jumps to the same position in the pass of the tunings, to an output of 1 000 packets a
/// block that begins a System Exclusive message only with room for `least` packets.
fn goes_on_after_jumps(least: usize) {
    let packets = retuned();
    let clip = clip(&packets);
    let mut transports = sought_from_the_middle(2.0).to_vec();
    // And once more: the chase of the first jump returns what was sent before it, and so does
    // that of the second, which goes on with it. It comes with the returns sent and the dumps
    // of the chase part way.
    let at = 9 * BLOCK;
    let mut machine = Machine::new(transports[1].1.clone());
    let command = Command::Seek {
        to: Beat::new(2.0),
        at: Frame::new(at).into(),
    };
    machine.command(command, Frame::ZERO).unwrap();
    transports.push((at, machine.advance(Frame::new(at)).unwrap().clone()));
    let mut player = player();
    let mut out = Vec::new();
    for n in 0..60 {
        let from = n * BLOCK;
        let transport = &transports.iter().rev().find(|t| t.0 <= from).unwrap().1;
        let mut room = 1_000;
        player.process(
            &placed(&clip),
            transport,
            Frame::new(from)..Frame::new(from + BLOCK),
            |at, packet| {
                let starts = matches!(
                    packet.decode(),
                    Ok(Message::SysEx7(_, sent)) if sent.form() == Form::Start
                );
                let taken = room > 0 && !(starts && room < least);
                if taken {
                    room -= 1;
                    out.push((at.get(), packet));
                }
                taken
            },
        );
    }
    let before = packets.iter().filter(|p| p.0 < 2.0).map(|p| p.1);
    // No program of the second pass that went after the first jump is sent twice.
    let since: Vec<Ump> = out
        .iter()
        .filter(|sent| sent.0 >= BEFORE_THE_JUMP)
        .map(|sent| sent.1)
        .collect();
    let late: Vec<Vec<Ump>> = messages(&since)
        .into_iter()
        .filter_map(|(late, message)| late.then_some(message))
        .collect();
    for (n, message) in late.iter().enumerate() {
        assert!(!late[..n].contains(message), "message {n} again");
    }
    // What had gone of the returns and of the chase is not sent again.
    let after = out.iter().filter(|sent| sent.0 >= at).count();
    let chase = whole_chase(&told(before.clone())).len();
    assert!(
        after > 0 && after < chase,
        "{after} after the jump, a chase has {chase}"
    );
    assert_eq!(
        whole_chase(&told(out.iter().map(|sent| sent.1))),
        whole_chase(&told(before))
    );
}

/// A call ends part way through a program: the rest of it goes before the jump is taken.
#[test]
fn a_jump_to_the_same_position_goes_on_after_a_piece_part_way() {
    goes_on_after_jumps(1);
}

/// A call ends between two programs, with the next written and none of it gone.
#[test]
fn a_jump_to_the_same_position_goes_on_with_a_piece_that_had_not_gone() {
    goes_on_after_jumps(68);
}

/// A MIDI 2.0 clip that sets controllers of 16 Channels on beat 1: no tuning, and a Settings
/// piece of many messages.
fn wide_settings() -> Vec<(f64, Ump)> {
    let mut packets = Vec::new();
    for channel in 0..16 {
        let address = Address {
            group: Group::MIN,
            channel: MidiChannel::new(channel).unwrap(),
        };
        for controller in [1, 5, 7, 10, 11, 71, 72, 73, 74, 91, 93] {
            let change = ChannelVoice::ControlChange {
                controller: ControllerNumber::new(controller).unwrap(),
                value: ControlValue::new(0x4000_0000 + u32::from(channel)),
            };
            packets.push((1.0, Ump::from(Message::midi2(address, change))));
        }
    }
    packets
}

/// What `player` sends in 40 blocks under `transports` to an output that takes `most` packets
/// a block.
fn narrow(clip: &ClipTimeline, most: usize, transports: &[(u64, Transport)]) -> Out {
    let mut player = player();
    let mut out = Vec::new();
    for n in 0..40 {
        let from = n * BLOCK;
        let transport = &transports.iter().rev().find(|t| t.0 <= from).unwrap().1;
        let mut room = most;
        player.process(
            &placed(clip),
            transport,
            Frame::new(from)..Frame::new(from + BLOCK),
            |at, packet| {
                let taken = room > 0;
                if taken {
                    room -= 1;
                    out.push((at.get(), packet));
                }
                taken
            },
        );
    }
    out
}

#[test]
fn a_jump_to_the_same_position_part_way_through_the_settings_sends_the_rest_of_them() {
    let packets = wide_settings();
    let clip = clip(&packets);
    // Block 2 of 4: a jump with the Settings piece part sent.
    let at = 2 * BLOCK;
    let [before, after] = sought_on(2.0, at);
    let straight = narrow(&clip, 50, std::slice::from_ref(&before));
    let out = narrow(&clip, 50, &[before, after]);
    let packets_of = |out: &Out| out.iter().map(|sent| sent.1).collect::<Vec<_>>();
    assert!(straight.iter().any(|sent| sent.0 >= at + BLOCK), "part way");
    assert_eq!(packets_of(&out), packets_of(&straight));
}

#[test]
fn a_jump_elsewhere_part_way_through_the_settings_returns_what_was_sent() {
    let packets = wide_settings();
    let clip = clip(&packets);
    let at = 2 * BLOCK;
    let out = narrow(&clip, 50, &sought_on(0.0, at));
    let sent = out.iter().filter(|sent| sent.0 < at).count();
    assert!(
        sent > 0 && sent < packets.len(),
        "{sent} of {}",
        packets.len()
    );
    let heard = told(out.iter().map(|sent| sent.1));
    assert_reads_as(&heard, &told([]), "back at the start");
}

/// A stop of an output that was told many tuning programs returns it over calls, as a chase goes.
#[test]
fn a_stop_returns_a_large_tuning_store_in_pieces() {
    let clip = clip(&retuned());
    let mut player = player();
    let playing = playing(stopped(tempo(120.0), MeterMap::default()), 0, 2.0);
    let mut out = play_from(&mut player, &clip, &[(0, playing)], 0, 20 * BLOCK, BLOCK);
    let before = out.len();
    let halted = stopped(tempo(120.0), MeterMap::default());
    let mut calls = 0;
    for n in 20..60 {
        if player.is_idle(&halted) {
            break;
        }
        let from = n * BLOCK;
        let transports = [(from, halted.clone())];
        let sent = play_from(&mut player, &clip, &transports, from, from + BLOCK, BLOCK);
        assert!(sent.len() <= MOST_A_CALL, "{} packets", sent.len());
        calls += usize::from(!sent.is_empty());
        out.extend(sent);
    }
    assert!(player.is_idle(&halted));
    assert!(calls >= 3, "{calls} calls, {} packets", out.len() - before);
    let heard = told(out.iter().map(|sent| sent.1));
    assert_reads_as(&heard, &told([]), "stopped");
}

/// A stop returns the output to its start, so a play after it sends what the first one did.
#[test]
fn a_play_after_a_stop_sends_what_the_first_play_did() {
    // And settings told at the value a receiver starts with, or that a return takes away only
    // in part: only a record that begins anew writes them again.
    let mut packets = retuned();
    packets.extend([(0.5, control(71, 64)), (0.5, control(84, 3))]);
    packets.sort_by(|a, b| a.0.total_cmp(&b.0));
    let clip = clip(&packets);
    let mut player = player();
    let rolling = playing(stopped(tempo(120.0), MeterMap::default()), 0, 2.0);
    let first = play_from(&mut player, &clip, &[(0, rolling)], 0, 20 * BLOCK, BLOCK);
    let halted = stopped(tempo(120.0), MeterMap::default());
    play_from(
        &mut player,
        &clip,
        &[(0, halted.clone())],
        20 * BLOCK,
        60 * BLOCK,
        BLOCK,
    );
    assert!(player.is_idle(&halted));
    let again = playing(halted, 60 * BLOCK, 2.0);
    let second = play_from(
        &mut player,
        &clip,
        &[(0, again)],
        60 * BLOCK,
        80 * BLOCK,
        BLOCK,
    );
    let packets = |out: &Out| out.iter().map(|sent| sent.1).collect::<Vec<_>>();
    assert!(first.len() > 8_000, "{}", first.len());
    assert!(
        packets(&second) == packets(&first),
        "{} packets, the first play {}",
        second.len(),
        first.len()
    );
}

/// The second walk of a chase reads the clip on to where it has played and no further, so what
/// the clip plays while the unselected programs go out is sent once, on its own frame.
#[test]
fn a_clip_plays_on_while_the_unselected_programs_go_out() {
    // A Control Change on the first frame of a block, and a Program Change in one.
    let (change_at, program_at) = (8 * BLOCK, 9 * BLOCK + 16);
    let beat = |frame: u64| 2.0 + frame as f64 / 24_000.0;
    let mut packets = retuned();
    let volume = ChannelVoice::control_change(
        ControllerNumber::CHANNEL_VOLUME,
        ControlValue::new(0x1234_5678),
    );
    let program = ChannelVoice::ProgramChange {
        program: U7::new(9).unwrap(),
        bank: None,
    };
    packets.extend([
        (beat(change_at), midi2(volume)),
        (beat(program_at), midi2(program)),
    ]);
    packets.sort_by(|a, b| a.0.total_cmp(&b.0));
    let clip = clip(&packets);
    let rolling = playing(stopped(tempo(120.0), MeterMap::default()), 0, 2.0);
    let out = narrow(&clip, 1_000, &[(0, rolling)]);
    let channel_voice: Vec<(u64, Ump)> = out
        .iter()
        .copied()
        .filter(|sent| sent.1 == midi2(volume) || sent.1 == midi2(program))
        .collect();
    assert_eq!(
        channel_voice,
        [(change_at, midi2(volume)), (program_at, midi2(program))]
    );
    // Programs were still to go.
    let last_of_the_programs = out
        .iter()
        .rposition(|sent| matches!(sent.1.decode(), Ok(Message::SysEx7(..))))
        .unwrap();
    assert!(out[last_of_the_programs].0 > program_at);
    let heard = told(out.iter().map(|sent| sent.1));
    let before = packets
        .iter()
        .filter(|p| p.0 <= beat(program_at))
        .map(|p| p.1);
    assert_reads_as(&heard, &told(before), "played on");
}

/// A stop or a jump while the unselected programs go out drops that walk for one from the new
/// place.
#[test]
fn a_stop_or_a_jump_among_the_unselected_programs_starts_from_the_new_place() {
    let clip = clip(&retuned());
    let at = 7 * BLOCK;
    let rolling = playing(stopped(tempo(120.0), MeterMap::default()), 0, 2.0);
    let halted = stopped(tempo(120.0), MeterMap::default());
    let [_, sought] = sought_on(0.0, at);
    for then in [(at, halted), sought] {
        let out = narrow(&clip, 1_000, &[(0, rolling.clone()), then]);
        let before: Vec<Ump> = out
            .iter()
            .filter(|sent| sent.0 < at)
            .map(|sent| sent.1)
            .collect();
        assert!(
            messages(&before).iter().any(|message| message.0),
            "not among the unselected programs"
        );
        let heard = told(out.iter().map(|sent| sent.1));
        assert_reads_as(&heard, &told([]), "from the new place");
    }
}

/// A MIDI 1.0 clip that sets Volume on beat 1, then General MIDI 2 System On, and `after` more
/// messages of Expression on another Channel.
fn volume_then_system_on(after: u16) -> Vec<(f64, Ump)> {
    let system_on = sysex7::Payload::try_from([0x7E, 0x7F, 0x09, 0x03].as_slice()).unwrap();
    let mut packets = vec![(0.5, control(7, 40))];
    packets.extend(sysex7::Packets::from_payload(Group::MIN, system_on).map(|p| (0.75, p)));
    packets.extend((0..after).map(|n| {
        let value = U7::new((n % 128) as u8).unwrap();
        let change = channel_voice::Message::ControlChange {
            controller: ControllerNumber::EXPRESSION,
            value,
        };
        let address = Address {
            group: Group::MIN,
            channel: MidiChannel::new(1).unwrap(),
        };
        (1.0, Ump::from(Message::midi1(address, change)))
    }));
    packets
}

/// A device of its own mode ignores GM System On, so a chase for one still has what the clip set
/// before it, in a long clip as in a short one and whether or not the clip was made for it.
#[test]
fn a_chase_reads_the_clip_as_a_receiver_of_the_players_modes_does() {
    let own = Modes::Own(InitializedMode::PLAIN, PedalsAndModes::Keep);
    for after in [0, 3_000] {
        let clip = clip(&volume_then_system_on(after));
        for (modes, clip, kept) in [
            (None, clip.clone(), false),
            (Some(own), clip.clone(), true),
            (Some(own), clip.clone().with_modes(own), true),
        ] {
            let mut player = player();
            if let Some(modes) = modes {
                player = player.with_modes(modes);
            }
            let out = play(&mut player, &clip, &from_beat_4(), 8 * BLOCK);
            let volume = out.iter().any(|sent| sent.1 == control(7, 40));
            assert_eq!(volume, kept, "{after} after, {modes:?}");
            let system_on = out
                .iter()
                .any(|sent| matches!(sent.1.decode(), Ok(Message::SysEx7(..))));
            assert_eq!(system_on, !kept, "{after} after, {modes:?}");
        }
    }
}

/// The MPE receivers an output of Groups 1 and 4 goes to, told `packets`.
fn zoned(packets: impl IntoIterator<Item = Ump>) -> [(Group, mpe::Receiver<u32>); 2] {
    let level = Level2::new().with_recommended_ignores(false);
    let config = Config::new(NonZeroUsize::MIN, Semitones::new(48.0), Capacity::DEFAULT)
        .with_modes(Modes::GeneralMidi(GeneralMidi::Level2(level)))
        .with_nrpn();
    let mut receivers = [0, 3].map(|group| {
        let group = Group::new(group).unwrap();
        (group, mpe::Receiver::new(group, config))
    });
    for packet in packets {
        let Ok(Message::Midi2ChannelVoice(address, voice)) = packet.decode() else {
            continue;
        };
        let (_, receiver) = receivers
            .iter_mut()
            .find(|of| of.0 == address.group)
            .unwrap();
        receiver.receive(address.channel, voice, 0, |_| None);
    }
    receivers
}

/// Asserts that `got` has the zones and, on every Channel, the values of `want`.
fn assert_zoned_as(
    got: &[(Group, mpe::Receiver<u32>); 2],
    want: &[(Group, mpe::Receiver<u32>); 2],
    what: &str,
) {
    for ((group, got), (_, want)) in got.iter().zip(want) {
        let what = format!("{what}, Group {}", group.get());
        assert_eq!(got.layout(), want.layout(), "{what}");
        let voice = |receiver: &mpe::Receiver<u32>, channel| {
            let universal = receiver.general_midi().universal_receiver();
            universal.channel_voice_receiver().items(channel)
        };
        for channel in MidiChannel::all() {
            let differs: Vec<_> = voice(want, channel)
                .differences(&voice(got, channel))
                .iter()
                .filter(|&item| item != ChannelItem::Value(ChannelValue::Program))
                .collect();
            assert_eq!(differs, [], "{what}, Channel {}", channel.get());
        }
    }
}

/// A MIDI 2.0 clip that on beat 1 sets up a lower zone of three Member Channels on Group 1 and an
/// upper zone of two on Group 4, and then settings of their channels; before the zones it sets
/// the Volume of a channel that enters one.
fn with_zones() -> Vec<(f64, Ump)> {
    let at = |group, channel| Address {
        group: Group::new(group).unwrap(),
        channel: MidiChannel::new(channel).unwrap(),
    };
    let change = |group, channel, voice| Ump::from(Message::midi2(at(group, channel), voice));
    let zone = |members: u32| ChannelVoice::RegisteredController {
        controller: Rpn::new(U7::MIN, U7::new(6).unwrap()),
        value: ControlValue::new(members << 25),
    };
    let control = |number, value| {
        let number = ControllerNumber::new(number).unwrap();
        ChannelVoice::control_change(number, ControlValue::new(value))
    };
    let bend = ChannelVoice::PitchBend(BendValue::new(0x9000_0000));
    vec![
        (0.2, change(0, 1, control(7, 0x3000_0000))),
        (1.0, change(0, 0, zone(3))),
        (1.0, change(3, 15, zone(2))),
        (2.0, change(0, 1, control(74, 0x2000_0000))),
        (2.0, change(0, 2, bend)),
        (2.0, change(0, 0, control(7, 0x4000_0000))),
        (2.0, change(3, 14, control(74, 0x6000_0000))),
        (2.0, change(3, 15, control(10, 0x1000_0000))),
    ]
}

/// A jump past a clip's MPE zones sets them up with what their channels were told since, and one
/// back before them takes them down, on each Group, for a fresh output and for one that has the
/// other state.
#[test]
fn a_jump_past_and_back_before_mpe_zones_brings_the_output_there() {
    let packets = with_zones();
    let clip = clip(&packets);
    let until = |beat: f64| {
        let before = packets.iter().filter(move |p| p.0 < beat).map(|p| p.1);
        zoned(before)
    };
    let zones = until(4.0);
    assert!(zones.iter().all(|of| of.1.layout().is_some()));

    // A fresh output, from each side.
    for beat in [4.0, 0.5] {
        let stopped = stopped(tempo(120.0), MeterMap::default());
        let out = play(
            &mut player(),
            &clip,
            &[(0, playing(stopped, 0, beat))],
            BLOCK,
        );
        let heard = zoned(out.iter().map(|sent| sent.1));
        assert_zoned_as(&heard, &until(beat), "fresh");
    }

    // One output, past, back and past again.
    let mut machine = Machine::new(rolling());
    let mut player = player();
    let mut transport = rolling();
    let mut out = Vec::new();
    let mut from = 0;
    for (n, to) in (1..).zip([4.0, 0.5, 4.0]) {
        let at = n * 32 * BLOCK;
        let command = Command::Seek {
            to: Beat::new(to),
            at: Frame::new(at).into(),
        };
        machine.command(command, Frame::ZERO).unwrap();
        out.extend(play_from(
            &mut player,
            &clip,
            &[(from, transport)],
            from,
            at,
            BLOCK,
        ));
        transport = machine.advance(Frame::new(at)).unwrap().clone();
        from = at;
        let here = [(at, transport.clone())];
        out.extend(play_from(&mut player, &clip, &here, at, at + BLOCK, BLOCK));
        from += BLOCK;
        let heard = zoned(out.iter().map(|sent| sent.1));
        assert_zoned_as(&heard, &until(to), &format!("jump {n}, to beat {to}"));
    }
}

/// The SysEx7 packets of `message` to `to`.
fn universal_packets(to: Recipient, message: Universal) -> Vec<Ump> {
    let addressed = Addressed {
        device_id: to,
        message,
    };
    let payload = addressed.payload();
    let payload = sysex7::Payload::from(payload.as_slice());
    sysex7::Packets::from_payload(Group::MIN, payload).collect()
}

/// A MIDI 2.0 clip that sets on beat 1 everything a General MIDI 2 receiver keeps but the tuning
/// programs: on 16 Channels, each told to be a Rhythm Channel, every controller, registered parameter and
/// SoundFont generator, a Scale/Octave Tuning of its own, both Controller Destination Settings
/// and the Key-Based Instrument Controls of every key; and the effects and Master settings.
fn everything() -> Vec<Ump> {
    let word = |value: u32| ControlValue::new(value);
    let number = |n: u8| U7::new(n).unwrap();
    let address = |channel| Address {
        group: Group::MIN,
        channel,
    };
    // The Drum Sets first: a Melody Channel takes no Key-Based Instrument Control.
    let mut packets: Vec<Ump> = MidiChannel::all()
        .map(|channel| {
            let drum_set = ChannelVoice::ProgramChange {
                program: number(1),
                bank: Some(Bank {
                    msb: number(120),
                    lsb: number(0),
                }),
            };
            Ump::from(Message::midi2(address(channel), drum_set))
        })
        .collect();
    let mut voices = Vec::new();
    for channel in MidiChannel::all() {
        let mut send =
            |voice: ChannelVoice| voices.push(Ump::from(Message::midi2(address(channel), voice)));
        for controller in (1..=119).chain([126]) {
            if matches!(controller, 6 | 32 | 38 | 96..=101) {
                continue;
            }
            send(ChannelVoice::ControlChange {
                controller: ControllerNumber::new(controller).unwrap(),
                value: word(0x2345_6789),
            });
        }
        for bank in [0, 0x3D] {
            // Registered Parameter 6 of bank 0 configures an MPE zone, which clears its
            // channels: no setting.
            for index in (0..=8).filter(|&index| (bank, index) != (0, 6)) {
                send(ChannelVoice::RegisteredController {
                    controller: Rpn::new(number(bank), number(index)),
                    value: word(0x0600_0000),
                });
            }
        }
        for index in 0..100 {
            send(ChannelVoice::AssignableController {
                controller: Nrpn::new(number(120), number(index)),
                value: word(0x8100_0000),
            });
        }
        send(ChannelVoice::ChannelPressure(word(0x4000_0000)));
        send(ChannelVoice::PitchBend(BendValue::new(0x9000_0000)));
    }

    let mut universal = |to: Recipient, message: Universal| {
        packets.extend(universal_packets(to, message));
    };
    let device = |message| Universal::RealTime(RealTime::DeviceControl(message));
    for to in [Recipient::AllCall, Recipient::Device(DeviceId::DEFAULT)] {
        universal(
            to,
            device(DeviceControl::MasterVolume(U14::new(9_000).unwrap())),
        );
        universal(
            to,
            device(DeviceControl::MasterBalance(U14::new(100).unwrap())),
        );
    }
    let fine = DeviceControl::MasterFineTuning(U14::new(9_000).unwrap());
    universal(Recipient::AllCall, device(fine));
    let coarse = DeviceControl::MasterCoarseTuning(number(70));
    universal(Recipient::AllCall, device(coarse));
    for (slot, parameters) in [
        (
            slot_path::reverb(),
            &[(reverb::TYPE, 0), (reverb::TIME, 9)][..],
        ),
        (
            slot_path::chorus(),
            &[
                (chorus::TYPE, 0),
                (chorus::MOD_RATE, 9),
                (chorus::MOD_DEPTH, 9),
                (chorus::FEEDBACK, 9),
                (chorus::SEND_TO_REVERB, 9),
            ][..],
        ),
    ] {
        let width = (
            ParameterIdWidth::new(1).unwrap(),
            ValueWidth::new(1).unwrap(),
        );
        let message = parameters.iter().fold(
            GlobalParameters::new(slot, width.0, width.1),
            |message, &(id, value)| {
                let parameter = Parameter {
                    id: U28::new(id).unwrap(),
                    value: U28::new(value).unwrap(),
                };
                message.with_parameter(parameter).unwrap()
            },
        );
        universal(
            Recipient::AllCall,
            device(DeviceControl::GlobalParameterControl(message)),
        );
    }
    for channel in MidiChannel::all() {
        // A tuning of its own, so no two Channels share a message.
        let offsets = [U14::new(100 + u16::from(channel.get())).unwrap(); 12];
        let octave = ScaleOctave {
            channels: [channel].into_iter().collect(),
            offsets: Offsets(offsets),
        };
        let octave = Dumps::ScaleOctaveTuning2Byte(octave);
        universal(
            Recipient::AllCall,
            Universal::NonRealTime(NonRealTime::MidiTuningStandard(octave)),
        );
        let sources = [
            ControlSource::ChannelPressure,
            ControlSource::ControlChange(Routed::new(16).unwrap()),
        ];
        for source in sources {
            let message = (0..6).fold(Setting::new(source, channel), |message, parameter| {
                let destination = Destination {
                    parameter: MaybeReserved::from_raw(parameter),
                    range: number(0x50),
                };
                message.with_destination(destination).unwrap()
            });
            universal(
                Recipient::AllCall,
                Universal::RealTime(RealTime::ControllerDestinationSetting(message)),
            );
        }
        for key in 0..128 {
            let empty = KeyMessage::new(channel, NoteNumber::new(key).unwrap());
            let message = [7, 10, 91, 93]
                .into_iter()
                .fold(empty, |message, controller| {
                    let control = Control {
                        controller: KeyController::new(controller).unwrap(),
                        value: number(1),
                    };
                    message.with_control(control).unwrap()
                });
            universal(
                Recipient::AllCall,
                Universal::RealTime(RealTime::KeyBasedInstrumentControl(message)),
            );
        }
    }
    // The controllers last, so that the player reads them from the clip itself: a status told
    // by a checkpoint says a controller's position in fewer messages.
    packets.extend(voices);
    packets
}

#[test]
fn a_chase_of_every_setting_there_is_arrives_over_calls_as_the_clip_has_it() {
    let packets = everything();
    let timed: Vec<(f64, Ump)> = packets.iter().map(|&packet| (1.0, packet)).collect();
    let clip = clip(&timed);
    let transport = playing(stopped(tempo(120.0), MeterMap::default()), 0, 2.0);
    let mut player = player();
    let mut out = Vec::new();
    for n in 0..100 {
        let from = n * BLOCK;
        let transports = [(0, transport.clone())];
        let call = play_from(&mut player, &clip, &transports, from, from + BLOCK, BLOCK);
        assert!(call.len() <= MOST_A_CALL, "{} packets", call.len());
        out.extend(call.iter().map(|sent| sent.1));
    }
    assert!(out.len() > 2_000, "{} packets", out.len());
    let reference = told(packets.iter().copied());
    assert_reads_as(&told(out), &reference, "every setting");
}

/// A MIDI 1.0 clip that on beat 1 sets the pitch bend range and two controllers of Channels 1
/// and 10, and selects no parameter after.
fn ranged() -> Vec<(f64, Ump)> {
    let mut packets = Vec::new();
    for channel in [0, 9] {
        let address = Address {
            group: Group::MIN,
            channel: MidiChannel::new(channel).unwrap(),
        };
        for (controller, value) in [(1, 40), (11, 90), (101, 0), (100, 0), (6, 7)]
            .into_iter()
            .chain([(101, 127), (100, 127)])
        {
            let change = channel_voice::Message::ControlChange {
                controller: ControllerNumber::new(controller).unwrap(),
                value: U7::new(value).unwrap(),
            };
            packets.push((1.0, Ump::from(Message::midi1(address, change))));
        }
    }
    packets
}

/// The parameter a MIDI 1.0 receiver of `out` has selected on `channel`: the last Control
/// Changes 101 and 100 it was sent, or none selected when there is none.
fn selected(out: &[Ump], channel: u8) -> (u8, u8) {
    let mut selected = (127, 127);
    for &packet in out {
        if let Ok(Message::Midi1ChannelVoice(
            address,
            channel_voice::Message::ControlChange { controller, value },
        )) = packet.decode()
            && address.channel.get() == channel
        {
            match controller.get() {
                101 => selected.0 = value.get(),
                100 => selected.1 = value.get(),
                _ => {}
            }
        }
    }
    selected
}

/// Whether a Bank Select of `out` on `channel` has no Program Change after it: a MIDI 1.0
/// receiver keeps it for the next one.
fn bank_waits(out: &[Ump], channel: u8) -> bool {
    let mut waits = false;
    for &packet in out {
        if let Ok(Message::Midi1ChannelVoice(address, voice)) = packet.decode()
            && address.channel.get() == channel
        {
            match voice {
                channel_voice::Message::ControlChange { controller, .. }
                    if controller.get() == 0 || controller.get() == 32 =>
                {
                    waits = true;
                }
                channel_voice::Message::ProgramChange(_) => waits = false,
                _ => {}
            }
        }
    }
    waits
}

/// Plays `clip` from beat 2 into an output that takes `room` packets of the first block, stops on
/// the second, when the output takes nothing for `refusing` blocks, and takes all after. Returns
/// what was sent up to the Stop and in all.
fn stopped_part_way(clip: &ClipTimeline, room: usize, refusing: u64) -> (Vec<Ump>, Vec<Ump>) {
    let rolling = playing(stopped(tempo(120.0), MeterMap::default()), 0, 2.0);
    let mut machine = Machine::new(rolling.clone());
    let stop = Command::Stop {
        mode: StopMode::Pause,
        at: Frame::new(BLOCK).into(),
    };
    machine.command(stop, Frame::ZERO).unwrap();
    let after = machine.advance(Frame::new(BLOCK)).unwrap().clone();
    let mut player = player();
    let (mut out, mut before) = (Vec::new(), 0);
    for n in 0..refusing + 4 {
        let transport = if n == 0 { &rolling } else { &after };
        let mut room = match n {
            0 => room,
            n if n <= refusing => 0,
            _ => usize::MAX,
        };
        player.process(
            &placed(clip),
            transport,
            Frame::new(n * BLOCK)..Frame::new((n + 1) * BLOCK),
            |_, packet| {
                let taken = room > 0;
                if taken {
                    room -= 1;
                    out.push(packet);
                }
                taken
            },
        );
        if n == 0 {
            before = out.len();
        }
    }
    assert!(player.is_idle(&after));
    (out[..before].to_vec(), out)
}

/// [`wide_settings`], with Channel 10 told Legato Footswitch (CC 68) on while it is a Melody
/// Channel: a Rhythm Channel drops that, so its chase makes it a Melody Channel on the way.
fn wide_settings_with_legato_drums() -> Vec<(f64, Ump)> {
    let address = Address {
        group: Group::MIN,
        channel: MidiChannel::new(9).unwrap(),
    };
    let bank = |msb| {
        let program = ChannelVoice::ProgramChange {
            program: U7::new(1).unwrap(),
            bank: Some(Bank {
                msb: U7::new(msb).unwrap(),
                lsb: U7::MIN,
            }),
        };
        (1.0, Ump::from(Message::midi2(address, program)))
    };
    let legato =
        ChannelVoice::control_change(ControllerNumber::new(68).unwrap(), ControlValue::MAX);
    let mut packets = wide_settings();
    packets.extend([
        bank(0x79),
        (1.0, Ump::from(Message::midi2(address, legato))),
        bank(0x78),
    ]);
    packets
}

#[test]
fn a_stop_part_way_through_a_chase_of_controllers_ends_a_rhythm_channel_as_it_began() {
    let clip = clip(&wide_settings());
    let drums = MidiChannel::new(9).unwrap();
    for refusing in [0, 3] {
        for room in 0..60 {
            let (_, all) = stopped_part_way(&clip, room, refusing);
            assert_eq!(told(all).role(drums), Role::Rhythm, "room {room}");
        }
    }
}

#[test]
fn a_stop_part_way_through_a_chase_leaves_a_rhythm_channel_a_rhythm_channel() {
    let clip = clip(&wide_settings_with_legato_drums());
    let drums = MidiChannel::new(9).unwrap();
    let mut melodic = 0;
    for refusing in [0, 3] {
        for room in 0..60 {
            let (before, all) = stopped_part_way(&clip, room, refusing);
            melodic += usize::from(told(before).role(drums) == Role::Melody);
            assert_eq!(told(all).role(drums), Role::Rhythm, "room {room}");
        }
    }
    assert!(melodic > 0, "no Stop found Channel 10 a Melody Channel");
}

#[test]
fn a_stop_part_way_through_a_chase_leaves_no_parameter_the_clip_had_not_selected() {
    let clip = clip(&ranged());
    let drums = MidiChannel::new(9).unwrap();
    let mut left = 0;
    for refusing in [0, 3] {
        for room in 0..40 {
            let (before, all) = stopped_part_way(&clip, room, refusing);
            for channel in [0, 9] {
                left += usize::from(selected(&before, channel) != (127, 127));
                assert_eq!(selected(&all, channel), (127, 127), "room {room}");
            }
            assert!(!bank_waits(&all, 9), "room {room}");
            assert_eq!(told(all).role(drums), Role::Rhythm, "room {room}");
        }
    }
    assert!(left > 0, "no Stop found a parameter selected");
}

#[test]
fn a_program_change_refused_at_a_stop_is_sent_by_a_later_call_and_the_player_is_not_idle() {
    let clip = clip(&wide_settings_with_legato_drums());
    let rolling = playing(stopped(tempo(120.0), MeterMap::default()), 0, 2.0);
    let mut machine = Machine::new(rolling.clone());
    let stop = Command::Stop {
        mode: StopMode::Pause,
        at: Frame::new(BLOCK).into(),
    };
    machine.command(stop, Frame::ZERO).unwrap();
    let after = machine.advance(Frame::new(BLOCK)).unwrap().clone();
    let mut player = player();
    let mut out = Vec::new();
    // The first block is taken up to its 30th packet, which leaves Channel 10 a Melody Channel;
    // for three blocks after, no Program Change is taken.
    for n in 0..5 {
        let transport = if n == 0 { &rolling } else { &after };
        let mut room = if n == 0 { 30 } else { usize::MAX };
        player.process(
            &placed(&clip),
            transport,
            Frame::new(n * BLOCK)..Frame::new((n + 1) * BLOCK),
            |_, packet| {
                let program = matches!(
                    packet.decode(),
                    Ok(Message::Midi2ChannelVoice(
                        _,
                        ChannelVoice::ProgramChange { .. }
                    ))
                );
                let taken = room > 0 && !(program && (1..4).contains(&n));
                if taken {
                    room -= 1;
                    out.push(packet);
                }
                taken
            },
        );
        assert_eq!(player.is_idle(transport), n == 4, "block {n}");
    }
    let drums = MidiChannel::new(9).unwrap();
    assert_eq!(told(out).role(drums), Role::Rhythm);
}

#[test]
fn a_clone_of_a_clip_timeline_shares_its_packets() {
    let first = clip(&[(0.0, on(60)), (1.0, off(60))]);
    let second = first.clone();
    assert!(core::ptr::eq(first.packets(), second.packets()));
}
